//! My Drive: the first full listing, the change log after it, one item by its id, a folder's
//! children (ARCHITECTURE §5, "Google Drive, reading").
//!
//! **The listing and the change log are one sequence.** Listing takes many requests, during which
//! the drive changes, so the change log's token is taken *before* the first page. When the last
//! page is read, the changes since that token follow, and only their end completes the sequence.
//! A change made while listing is therefore seen either way, and the later word counts.
//!
//! **What a listing leaves out is not deleted.** Google says that results may differ when items
//! come and go while pages are read. An item that is known and was not listed is a question for
//! [`MyDrive::item`].

use std::collections::HashSet;

use serde::Deserialize;
use serde::de::{Deserializer, SeqAccess, Visitor};

use crate::client::{Answer, GoogleDrive};
use crate::error::{Error, Failure};
use crate::http::BODY_CAP;
use crate::ids::{Cursor, InvalidValue, ItemId, Position};
use crate::items::{
    FIELDS, Item, ItemChange, Lenient, OutsideItem, OutsideReason, RawItem, convert, item_id,
    outside,
};
use crate::names::Name;

/// How many items a page is asked for: Google's largest. A listing costs the account the same
/// quota whatever its size.
const PAGE_SIZE: &str = "1000";

/// The most items one page may hold: this allows a server that ignores the size asked for, and
/// refuses one that would take unbounded memory.
pub const MAX_PAGE_ITEMS: usize = 5_000;

/// The most bytes read from one page. A thousand items take less than one mebibyte; Google's
/// names may be long.
pub const PAGE_BODY_CAP: usize = 16 * 1024 * 1024;

/// The most pages read of a search for one name in a folder, and the most pages in a row that bring
/// nothing new of the search for what is in the trash.
const MAX_SEARCH_PAGES: usize = 100;

/// One account's My Drive, known by its root folder. Cheap to clone.
#[derive(Clone, Debug)]
pub struct MyDrive {
    pub(crate) drive: GoogleDrive,
    root: ItemId,
}

/// Where reading the drive starts.
#[derive(Clone, Copy, Debug)]
pub enum ReadFrom<'a> {
    /// A full listing from its beginning: the first one, and after a [`FeedAnswer::Resync`].
    Start,
    /// A cursor of an earlier page.
    Cursor(&'a Cursor),
}

/// Where a page leaves the reading of the drive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FeedCursor {
    /// More follows at once. The tree is a mixture of two moments until the sequence ends.
    Next(Cursor),
    /// The sequence is complete: ask this cursor for what changes afterwards.
    Final(Cursor),
}

/// One page.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct FeedPage {
    /// What Google said, in its order. An item may be there several times, in later pages too: the
    /// last word counts.
    pub items: Vec<ItemChange>,
    /// Where to go on.
    pub cursor: FeedCursor,
}

/// What asking for a page gave.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FeedAnswer {
    /// A page.
    Page(FeedPage),
    /// The cursor leads nowhere, now or later. Start again from [`ReadFrom::Start`] and compare
    /// what is listed with the base. Nothing of the drive was learned: **nothing is deleted
    /// because of this**. Never the answer to [`ReadFrom::Start`].
    Resync(ResyncReason),
}

/// Why a cursor leads nowhere.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ResyncReason {
    /// Google refused its token (`400`, `404` or `410`). It documents that tokens of the change log
    /// do not expire and those of a listing do after some hours, and not how it says so.
    Refused,
    /// The stored cursor is damaged, or not one of ours. Nothing was sent.
    Damaged,
    /// The page names itself as the next one: following it would never end.
    Loop,
}

/// What Google says of one item asked for by its id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ItemAnswer {
    /// It is in My Drive.
    Present(Box<Item>),
    /// It is in the trash, by itself or with a folder above it.
    Trashed(Box<Item>),
    /// It exists, and not in My Drive: not a deletion.
    Outside(OutsideItem),
    /// It is not there for this account any more, and that is proven: Google did not find it,
    /// then showed the drive's root, and again did not find it. Either it was deleted for good or
    /// its owner no longer shares it; Google has one answer for both.
    Gone,
}

/// One page of a folder's children.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ChildrenPage {
    /// The children, without those in the trash.
    pub items: Vec<Item>,
    /// Children that Google describes in a way that puts them elsewhere: to be reported.
    pub outside: Vec<OutsideItem>,
    /// The next page's token, for [`MyDrive::children_page`]; it lasts some hours.
    pub next: Option<Cursor>,
}

// --- What Google sends --------------------------------------------------------------------

/// At most [`MAX_PAGE_ITEMS`] of `T`, counted while they are read.
struct Bounded<T>(Vec<T>);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Bounded<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Items<T>(std::marker::PhantomData<T>);

        impl<'de, T: Deserialize<'de>> Visitor<'de> for Items<T> {
            type Value = Bounded<T>;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("an array")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut items = Vec::new();
                while let Some(item) = seq.next_element()? {
                    if items.len() == MAX_PAGE_ITEMS {
                        return Err(serde::de::Error::custom("too many items in one page"));
                    }
                    items.push(item);
                }
                Ok(Bounded(items))
            }
        }

        deserializer.deserialize_seq(Items(std::marker::PhantomData))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawList {
    files: Bounded<RawItem>,
    #[serde(default)]
    next_page_token: Option<String>,
    #[serde(default)]
    incomplete_search: Lenient<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawChanges {
    changes: Bounded<RawChange>,
    #[serde(default)]
    next_page_token: Option<String>,
    #[serde(default)]
    new_start_page_token: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawChange {
    #[serde(default)]
    change_type: Lenient<String>,
    #[serde(default)]
    removed: Lenient<bool>,
    #[serde(default)]
    file_id: Option<String>,
    #[serde(default)]
    file: Option<RawItem>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawStart {
    start_page_token: String,
}

const BAD_PAGE: Error = Error::InvalidResponse {
    reason: "a page of the drive is not valid",
};

fn cursor(made: Result<Cursor, InvalidValue>) -> Result<Cursor, Error> {
    made.map_err(|_| Error::InvalidResponse {
        reason: "a page token cannot be used",
    })
}

/// A page of a listing: its items, and the token of the next one.
pub(crate) fn parse_list(
    body: &[u8],
    root: &ItemId,
) -> Result<(Vec<ItemChange>, Option<String>), Error> {
    let raw: RawList = serde_json::from_slice(body).map_err(|_| BAD_PAGE)?;
    if raw.incomplete_search.0 == Some(true) {
        return Err(Error::IncompleteListing);
    }
    let items = (raw.files.0.into_iter())
        .map(|item| convert(item, root))
        .collect::<Result<_, _>>()?;
    Ok((items, raw.next_page_token.filter(|token| !token.is_empty())))
}

/// A page of the change log.
pub(crate) fn parse_changes(body: &[u8], root: &ItemId) -> Result<FeedPage, Error> {
    let raw: RawChanges = serde_json::from_slice(body).map_err(|_| BAD_PAGE)?;
    let mut items = Vec::with_capacity(raw.changes.0.len());
    for change in raw.changes.0 {
        items.extend(convert_change(change, root)?);
    }
    let some = |token: Option<String>| token.filter(|token| !token.is_empty());
    let cursor = match (some(raw.next_page_token), some(raw.new_start_page_token)) {
        (Some(next), None) => FeedCursor::Next(cursor(Cursor::changes(&next))?),
        (None, Some(start)) => FeedCursor::Final(cursor(Cursor::changes(&start))?),
        // Both would leave open whether the sequence is complete, neither would end it nowhere.
        _ => {
            return Err(Error::InvalidResponse {
                reason: "a page of changes has not one way on",
            });
        }
    };
    Ok(FeedPage { items, cursor })
}

/// `None` for a change of a shared drive, which is no item.
fn convert_change(change: RawChange, root: &ItemId) -> Result<Option<ItemChange>, Error> {
    if change.change_type.0.as_deref() == Some("drive") {
        return Ok(None);
    }
    let id = item_id(change.file_id.as_deref().unwrap_or_default())?;
    let removed = change.removed.0 == Some(true);
    let Some(file) = change.file else {
        if !removed {
            tracing::warn!(item = id.as_str(), "a change does not say what changed");
            return Ok(Some(outside(id, None, OutsideReason::NotDescribed)));
        }
        if id == *root {
            return Err(Error::InvalidResponse {
                reason: "the drive's root was removed",
            });
        }
        return Ok(Some(ItemChange::Removed(id)));
    };
    if file.id != id.as_str() {
        return Err(Error::InvalidResponse {
            reason: "a change describes another item than it names",
        });
    }
    let described = convert(file, root)?;
    Ok(Some(match described {
        // Removed from the log and still described (`includeCorpusRemovals`): it exists.
        ItemChange::Present(item) if removed => {
            outside(item.id, Some(item.name), OutsideReason::LeftTheLog)
        }
        described => described,
    }))
}

fn parse_start(body: &[u8]) -> Result<String, Error> {
    let raw: RawStart = serde_json::from_slice(body).map_err(|_| Error::InvalidResponse {
        reason: "the change log's token is not valid",
    })?;
    // Empty, it could not be told from no token.
    (!raw.start_page_token.is_empty())
        .then_some(raw.start_page_token)
        .ok_or(Error::InvalidResponse {
            reason: "the change log's token is empty",
        })
}

/// Google's answer for the item `asked`.
pub(crate) fn parse_item(body: &[u8], root: &ItemId, asked: &ItemId) -> Result<ItemAnswer, Error> {
    let raw: RawItem = serde_json::from_slice(body).map_err(|_| Error::InvalidResponse {
        reason: "an item is not valid",
    })?;
    if raw.id != asked.as_str() {
        return Err(Error::InvalidResponse {
            reason: "the answer is about another item than was asked for",
        });
    }
    match convert(raw, root)? {
        ItemChange::Present(item) => Ok(ItemAnswer::Present(item)),
        ItemChange::Trashed { item, .. } => Ok(ItemAnswer::Trashed(item)),
        ItemChange::Outside(item) => Ok(ItemAnswer::Outside(item)),
        // A single item has no such form.
        ItemChange::Removed(_) => Err(BAD_PAGE),
    }
}

/// Whether Google refused a page token. No other parameter of the request can be wrong.
fn refuses_token(failure: &Failure) -> bool {
    matches!(failure.status, 400 | 404 | 410)
}

/// `text` inside the quotes of a search (`\` and `'` escaped, as Google's guide says).
fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\\', "\\\\").replace('\'', "\\'"))
}

impl MyDrive {
    pub(crate) fn new(drive: GoogleDrive, root: ItemId) -> Self {
        Self { drive, root }
    }

    /// The root folder.
    #[must_use]
    pub fn root(&self) -> &ItemId {
        &self.root
    }

    /// The account's connection.
    #[must_use]
    pub fn account(&self) -> &GoogleDrive {
        &self.drive
    }

    /// The next page of what is in the drive or has changed in it.
    ///
    /// The caller stores each page with its cursor in one transaction, follows
    /// [`FeedCursor::Next`] until a page ends with [`FeedCursor::Final`], and asks that cursor for
    /// later changes. The first page of a listing begins with the root folder, which Google does
    /// not list by itself. Items in the trash are listed too, as [`ItemChange::Trashed`].
    ///
    /// Google may report a trashed or restored folder alone; what was in it goes and comes with
    /// it. Nothing is said of an item that is in the drive and whose folder is not.
    ///
    /// # Errors
    ///
    /// [`Error::AnotherDrive`] when the account's root is not this one, before anything is listed;
    /// [`Error::IncompleteListing`]; [`Error::InvalidResponse`] for a page that breaks a rule: it is
    /// refused whole; and those of every call. After each the same cursor can be asked again.
    pub async fn feed_page(&self, from: ReadFrom<'_>) -> Result<FeedAnswer, Error> {
        match from {
            ReadFrom::Start => self.first_page().await.map(FeedAnswer::Page),
            ReadFrom::Cursor(asked) => {
                let page = match asked.position() {
                    None => return Ok(resync(ResyncReason::Damaged)),
                    Some(Position::Listing { start, page }) => {
                        self.list_page(start, Some(page)).await?
                    }
                    Some(Position::Changes { token }) => self.changes_page(token).await?,
                };
                Ok(match page {
                    None => resync(ResyncReason::Refused),
                    Some(page) if page.cursor == FeedCursor::Next(asked.clone()) => {
                        resync(ResyncReason::Loop)
                    }
                    Some(page) => FeedAnswer::Page(page),
                })
            }
        }
    }

    async fn first_page(&self) -> Result<FeedPage, Error> {
        if self.drive.root().await? != self.root {
            return Err(Error::AnotherDrive);
        }
        let ItemAnswer::Present(root) = self.ask(&self.root).await?.map_err(Failure::into_error)?
        else {
            return Err(Error::InvalidResponse {
                reason: "the drive's root is not where it belongs",
            });
        };
        // Before the first page: what changes from here on is in the log.
        let query = [("supportsAllDrives", "true"), ("fields", "startPageToken")];
        let endpoints = &self.drive.inner.endpoints;
        let url = endpoints.address("drive/v3/changes/startPageToken", &query)?;
        let start = parse_start(&self.drive.read_ok(url, BODY_CAP).await?)?;
        let mut page = (self.list_page(&start, None).await?).ok_or(BAD_PAGE)?;
        page.items.insert(0, ItemChange::Present(root));
        Ok(page)
    }

    /// A page of the full listing; `None` when Google refused the page's token.
    async fn list_page(&self, start: &str, page: Option<&str>) -> Result<Option<FeedPage>, Error> {
        let fields = format!("nextPageToken,incompleteSearch,files({FIELDS})");
        let mut query = vec![
            ("corpora", "user"),
            ("spaces", "drive"),
            ("pageSize", PAGE_SIZE),
            ("fields", fields.as_str()),
        ];
        query.extend(page.map(|page| ("pageToken", page)));
        let url = (self.drive.inner.endpoints).address("drive/v3/files", &query)?;
        let body = match self.drive.read(url, PAGE_BODY_CAP).await? {
            Answer::Ok(body) => body,
            Answer::Failed(failure) if page.is_some() && refuses_token(&failure) => {
                return Ok(None);
            }
            Answer::Failed(failure) => return Err(failure.into_error()),
        };
        let (items, next) = parse_list(&body, &self.root)?;
        tracing::debug!(
            items = items.len(),
            last = next.is_none(),
            "read a page of the drive"
        );
        let next = match next {
            Some(next) => Cursor::listing(start, &next),
            None => Cursor::changes(start),
        };
        Ok(Some(FeedPage {
            items,
            cursor: FeedCursor::Next(cursor(next)?),
        }))
    }

    /// A page of the change log; `None` when Google refused its token.
    ///
    /// `restrictToMyDrive` is not sent: what it leaves out would be the word that an item left My
    /// Drive. `includeCorpusRemovals` tells an item that moved to a shared drive from one that is
    /// gone.
    async fn changes_page(&self, token: &str) -> Result<Option<FeedPage>, Error> {
        let fields = format!(
            "nextPageToken,newStartPageToken,changes(changeType,removed,fileId,file({FIELDS}))"
        );
        let query = [
            ("pageToken", token),
            ("spaces", "drive"),
            ("pageSize", PAGE_SIZE),
            ("includeRemoved", "true"),
            ("includeCorpusRemovals", "true"),
            ("supportsAllDrives", "true"),
            ("includeItemsFromAllDrives", "false"),
            ("fields", fields.as_str()),
        ];
        let url = (self.drive.inner.endpoints).address("drive/v3/changes", &query)?;
        match self.drive.read(url, PAGE_BODY_CAP).await? {
            Answer::Ok(body) => {
                let page = parse_changes(&body, &self.root)?;
                tracing::debug!(
                    items = page.items.len(),
                    complete = matches!(page.cursor, FeedCursor::Final(_)),
                    "read a page of changes"
                );
                Ok(Some(page))
            }
            Answer::Failed(failure) if refuses_token(&failure) => Ok(None),
            Answer::Failed(failure) => Err(failure.into_error()),
        }
    }

    /// One item as it is now (`files.get`).
    ///
    /// [`ItemAnswer::Gone`] is given on proof alone, since a local copy may follow into the trash
    /// because of it; anything less is an error, which deletes nothing.
    ///
    /// # Errors
    ///
    /// [`Error::AnotherDrive`] when the item was not found and the account's root is not this
    /// drive's; [`Error::Provider`] for a refusal that is not that proof; and those of every call.
    pub async fn item(&self, id: &ItemId) -> Result<ItemAnswer, Error> {
        if let Some(answer) = self.found(id).await? {
            return Ok(answer);
        }
        // Another account's items are all "not found" too: the root tells.
        if *id == self.root || self.drive.root().await? != self.root {
            return Err(Error::AnotherDrive);
        }
        // Google may have been in trouble for the first request alone.
        if let Some(answer) = self.found(id).await? {
            tracing::warn!(item = id.as_str(), "an item was missing for a moment");
            return Ok(answer);
        }
        tracing::debug!(item = id.as_str(), "the item is not in the drive");
        Ok(ItemAnswer::Gone)
    }

    /// The item, or `None` when Google says with exactly that word that it does not find it.
    pub(crate) async fn found(&self, id: &ItemId) -> Result<Option<ItemAnswer>, Error> {
        match self.ask(id).await? {
            Ok(answer) => Ok(Some(answer)),
            Err(failure) if failure.status == 404 && failure.says(&["notFound"]) => Ok(None),
            Err(failure) => Err(failure.into_error()),
        }
    }

    async fn ask(&self, id: &ItemId) -> Result<Result<ItemAnswer, Failure>, Error> {
        // Without `supportsAllDrives` an item that moved to a shared drive is "not found".
        let query = [("supportsAllDrives", "true"), ("fields", FIELDS)];
        let path = format!("drive/v3/files/{id}");
        let url = self.drive.inner.endpoints.address(&path, &query)?;
        Ok(match self.drive.read(url, BODY_CAP).await? {
            Answer::Ok(body) => Ok(parse_item(&body, &self.root, id)?),
            Answer::Failed(failure) => Err(failure),
        })
    }

    /// One page of what is in `folder` now, without what is in the trash; `page` is
    /// [`ChildrenPage::next`] of the page before. For a look at one folder: the tree comes from
    /// [`feed_page`](Self::feed_page), and what is missing here is not deleted.
    ///
    /// # Errors
    ///
    /// [`Error::ContentsHidden`] when the account may not see what is in the folder: Google would
    /// answer with nothing. [`Error::Provider`] when the folder is not there or the page's token is
    /// refused (start again without one), and those of every call.
    pub async fn children_page(
        &self,
        folder: &ItemId,
        page: Option<&Cursor>,
    ) -> Result<ChildrenPage, Error> {
        if page.is_none()
            && let Some(ItemAnswer::Present(item) | ItemAnswer::Trashed(item)) =
                self.found(folder).await?
            && item.abilities.list_children == Some(false)
        {
            return Err(Error::ContentsHidden);
        }
        self.children(folder, page).await
    }

    /// As [`children_page`](Self::children_page), for a folder that was just seen to be one whose
    /// contents may be listed.
    pub(crate) async fn children(
        &self,
        folder: &ItemId,
        page: Option<&Cursor>,
    ) -> Result<ChildrenPage, Error> {
        let search = format!("'{folder}' in parents and trashed = false");
        let token = match page.map(Cursor::position) {
            None => None,
            Some(Some(Position::Changes { token })) => Some(token),
            Some(_) => {
                return Err(Error::InvalidResponse {
                    reason: "a page token of a folder cannot be used",
                });
            }
        };
        let (found, next) = self
            .search(&search, token)
            .await?
            .map_err(Failure::into_error)?;
        let mut children = ChildrenPage {
            items: Vec::new(),
            outside: Vec::new(),
            next: next
                .map(|next| cursor(Cursor::changes(&next)))
                .transpose()?,
        };
        for change in found {
            match change {
                ItemChange::Present(item) => children.items.push(*item),
                ItemChange::Outside(item) => children.outside.push(item),
                ItemChange::Trashed { .. } | ItemChange::Removed(_) => {}
            }
        }
        Ok(children)
    }

    /// The items in `folder` that have exactly this name, whatever else a search takes for equal.
    /// `Err` is Google's refusal, a folder that is not there for one.
    pub(crate) async fn named(
        &self,
        folder: &ItemId,
        name: &Name,
    ) -> Result<Result<Vec<Item>, Failure>, Error> {
        let search = format!(
            "'{folder}' in parents and name = {} and trashed = false",
            quoted(name.as_str())
        );
        let mut items = Vec::new();
        let mut token: Option<String> = None;
        for _ in 0..MAX_SEARCH_PAGES {
            let (found, next) = match self.search(&search, token.as_deref()).await? {
                Ok(page) => page,
                Err(failure) => return Ok(Err(failure)),
            };
            items.extend(found.into_iter().filter_map(|change| match change {
                ItemChange::Present(item) if item.name == *name && item.placement.is_in(folder) => {
                    Some(*item)
                }
                _ => None,
            }));
            match next {
                Some(next) if token.as_ref() != Some(&next) => token = Some(next),
                Some(_) => break,
                None => return Ok(Ok(items)),
            }
        }
        // Not having seen all of it, nobody can say that the name is free.
        Err(Error::IncompleteListing)
    }

    /// What is in the trash because `folder` is, by Google's search, which may be behind.
    ///
    /// The search also finds everything in the folder that was put into the trash by itself, and that may
    /// be any number of items. So it goes on for as long as pages bring items that were on none before, and
    /// only a search that gets nowhere is given up: a page token that was there before, or
    /// [`MAX_SEARCH_PAGES`] pages in a row without a new item.
    ///
    /// # Errors
    ///
    /// [`Error::IncompleteListing`] for a search that was given up: nobody may take that for "nothing".
    pub(crate) async fn trashed_with(&self, folder: &ItemId) -> Result<Vec<ItemId>, Error> {
        let search = format!("'{folder}' in parents and trashed = true");
        let mut ids = Vec::new();
        let mut token: Option<String> = None;
        let mut tokens = HashSet::new();
        let mut seen = HashSet::new();
        let mut nothing_new = 0;
        loop {
            let (found, next) = self
                .search(&search, token.as_deref())
                .await?
                .map_err(Failure::into_error)?;
            let before = seen.len();
            seen.extend(found.iter().map(|change| change.id().clone()));
            nothing_new = if seen.len() > before {
                0
            } else {
                nothing_new + 1
            };
            ids.extend(found.into_iter().filter_map(|change| match change {
                // Put there itself, it was there before the folder, or somebody wanted it there.
                ItemChange::Trashed {
                    by_itself: Some(true),
                    ..
                }
                | ItemChange::Present(_)
                | ItemChange::Removed(_) => None,
                ItemChange::Trashed { item, .. } => Some(item.id),
                ItemChange::Outside(item) => Some(item.id),
            }));
            let Some(next) = next else {
                return Ok(ids);
            };
            if nothing_new >= MAX_SEARCH_PAGES || !tokens.insert(next.clone()) {
                return Err(Error::IncompleteListing);
            }
            token = Some(next);
        }
    }

    async fn search(
        &self,
        search: &str,
        token: Option<&str>,
    ) -> Result<Result<(Vec<ItemChange>, Option<String>), Failure>, Error> {
        let fields = format!("nextPageToken,incompleteSearch,files({FIELDS})");
        let mut query = vec![
            ("q", search),
            ("corpora", "user"),
            ("spaces", "drive"),
            ("pageSize", PAGE_SIZE),
            ("fields", fields.as_str()),
        ];
        query.extend(token.map(|token| ("pageToken", token)));
        let url = (self.drive.inner.endpoints).address("drive/v3/files", &query)?;
        Ok(match self.drive.read(url, PAGE_BODY_CAP).await? {
            Answer::Ok(body) => Ok(parse_list(&body, &self.root)?),
            Answer::Failed(failure) => Err(failure),
        })
    }
}

fn resync(reason: ResyncReason) -> FeedAnswer {
    tracing::info!(?reason, "the drive has to be listed from the start");
    FeedAnswer::Resync(reason)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn root() -> ItemId {
        ItemId::new("ROOT").unwrap()
    }

    fn changes(value: &serde_json::Value) -> Result<FeedPage, Error> {
        parse_changes(value.to_string().as_bytes(), &root())
    }

    #[test]
    fn a_page_of_changes_has_exactly_one_way_on() {
        assert!(changes(&json!({ "changes": [] })).is_err());
        assert!(
            changes(&json!({ "changes": [], "nextPageToken": "1", "newStartPageToken": "2" }))
                .is_err()
        );
        assert!(changes(&json!({ "newStartPageToken": "2" })).is_err());
        assert!(changes(&json!({ "changes": [], "newStartPageToken": "" })).is_err());
        let page = changes(&json!({ "changes": [], "newStartPageToken": "2" })).unwrap();
        assert_eq!(
            page.cursor,
            FeedCursor::Final(Cursor::changes("2").unwrap())
        );
    }

    #[test]
    fn removed_trashed_moved_away_and_undescribed_are_four_things() {
        let page = changes(&json!({ "newStartPageToken": "2", "changes": [
            { "changeType": "file", "fileId": "A", "removed": true },
            { "changeType": "file", "fileId": "B", "removed": false,
              "file": { "id": "B", "name": "b", "parents": ["ROOT"], "trashed": true } },
            { "changeType": "file", "fileId": "C", "removed": true,
              "file": { "id": "C", "name": "c", "parents": ["X"], "driveId": "D" } },
            { "changeType": "file", "fileId": "E", "removed": false },
            { "changeType": "file", "fileId": "F", "removed": true,
              "file": { "id": "F", "name": "f", "parents": ["ROOT"] } },
            { "changeType": "drive", "driveId": "D" },
            { "fileId": "G", "file": { "id": "G", "name": "g", "parents": ["ROOT"] } },
        ] }))
        .unwrap();
        let reasons: Vec<_> = (page.items.iter())
            .map(|change| match change {
                ItemChange::Removed(_) => "removed",
                ItemChange::Trashed { .. } => "trashed",
                ItemChange::Present(_) => "present",
                ItemChange::Outside(item) => match item.reason {
                    OutsideReason::SharedDrive => "shared drive",
                    OutsideReason::NotDescribed => "not described",
                    OutsideReason::LeftTheLog => "left",
                    _ => "outside",
                },
            })
            .collect();
        assert_eq!(
            reasons,
            [
                "removed",
                "trashed",
                "shared drive",
                "not described",
                "left",
                "present"
            ]
        );
    }

    #[test]
    fn a_change_that_cannot_be_trusted_refuses_the_page() {
        for change in [
            json!({ "changeType": "file", "removed": true }),
            json!({ "changeType": "file", "removed": true, "fileId": "ROOT" }),
            json!({ "changeType": "file", "fileId": "A", "file": { "id": "B" } }),
            json!({ "changeType": "file", "fileId": "a/b", "removed": true }),
            json!({ "changeType": "file", "fileId": "A", "file": { "name": "a" } }),
        ] {
            let page = json!({ "changes": [change], "newStartPageToken": "2" });
            assert!(changes(&page).is_err(), "{page}");
        }
    }

    #[test]
    fn a_listing_that_is_not_complete_is_not_used() {
        let list = |value: serde_json::Value| parse_list(value.to_string().as_bytes(), &root());
        assert!(matches!(
            list(json!({ "files": [], "incompleteSearch": true })),
            Err(Error::IncompleteListing)
        ));
        assert!(list(json!({ "incompleteSearch": false })).is_err());
        assert!(list(json!({ "files": [{ "name": "no id" }] })).is_err());
        let many: Vec<_> = (0..=MAX_PAGE_ITEMS)
            .map(|n| json!({ "id": format!("i{n}") }))
            .collect();
        assert!(list(json!({ "files": many })).is_err());
        assert!(list(json!({ "files": many[1..] })).is_ok());
        assert_eq!(
            list(json!({ "files": [], "nextPageToken": "" })).unwrap().1,
            None
        );
    }

    #[test]
    fn a_name_stays_inside_its_quotes() {
        assert_eq!(quoted(r"quinn's paper\essay"), r"'quinn\'s paper\\essay'");
        assert_eq!(quoted("' or 'a' in parents"), r"'\' or \'a\' in parents'");
        assert_eq!(quoted(r"a\"), r"'a\\'");
    }
}
