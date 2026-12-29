//! Uploading file content (ARCHITECTURE §5, "Google Drive, uploads").
//!
//! An upload is described once ([`Upload`]: where to, what content, which time).
//! [`MyDrive::start_upload`] sends a small file whole and for a larger one makes a session;
//! [`MyDrive::continue_upload`] sends its parts, from the start or from wherever Google got to.
//! The file appears, or gets its new content, with the last request; until then the drive shows
//! what it showed before.
//!
//! **What a caller keeps** to go on after a crash: the [`Upload`], with the id of a new file,
//! recorded before anything is sent; and the session's address with its [`UploadRecord`], stored
//! at each step `continue_upload` reports and deleted when the upload ends. Without them the same
//! `start_upload` again is just as safe; it only sends everything again.
//!
//! **One session, one content.** Everything sent is hashed on the way, and the last part goes
//! out only when the whole has the hash the upload was started with. A stored session is continued
//! only when the local file still begins with what was sent. So a file that is saved while it
//! uploads, or between two runs, never becomes a mix of two versions.
//!
//! **The last part is sent at once after a look at the drive**, and is small (at most 256 KiB):
//! Google cannot be told to write only over the version that was known, so what is known is read
//! again as late as it can be.

mod session;

use std::io;
use std::sync::Arc;

use bytes::Bytes;
use reqwest::Method;
use serde::Deserialize;
use serde_json::Value;
use url::Url;

use crate::error::Error;
use crate::hash::{FileContent, Md5Hasher};
use crate::http::{BODY_CAP, MAX_ATTEMPTS, is_unheard};
use crate::ids::{ItemId, RevisionId};
use crate::items::{FIELDS, Item};
use crate::my_drive::MyDrive;
use crate::timestamp::Timestamp;
use crate::write::{Destination, Known, NO_ITEM, Performed, Work, WriteRefusal, Written, no};
use session::Step;

#[cfg(feature = "fuzzing")]
pub(crate) use session::received_range;
pub use session::{SessionUrl, UploadRecord, UploadSession};

/// Every part of a session but the last is a multiple of this (Google's rule).
const PART_UNIT: u64 = 256 * 1024;

/// The largest part sent at once: what is held in memory, and what a broken connection sends
/// again.
const PART_MAX: u64 = 32 * PART_UNIT;

/// The largest file sent in one request with its metadata. Google allows 5 MB; a session costs
/// one request more and can go on after a break.
pub const SMALL_UPLOAD_MAX: u64 = 1024 * 1024;

/// The largest file Google Drive takes (`maxSize` in the API's own description).
pub const LARGEST_FILE: u64 = 5_497_558_138_880;

/// Where the content of an upload comes from: read at any position, in any order.
pub trait UploadSource: Send + Sync + 'static {
    /// Fills `buffer` with the content from `offset` on.
    ///
    /// # Errors
    ///
    /// [`io::ErrorKind::UnexpectedEof`] when the content ends before that.
    fn read_exact_at(&self, buffer: &mut [u8], offset: u64) -> io::Result<()>;
}

impl UploadSource for std::fs::File {
    fn read_exact_at(&self, buffer: &mut [u8], offset: u64) -> io::Result<()> {
        std::os::unix::fs::FileExt::read_exact_at(self, buffer, offset)
    }
}

impl UploadSource for Vec<u8> {
    fn read_exact_at(&self, buffer: &mut [u8], offset: u64) -> io::Result<()> {
        let part = usize::try_from(offset)
            .ok()
            .and_then(|start| self.get(start..start.checked_add(buffer.len())?))
            .ok_or(io::ErrorKind::UnexpectedEof)?;
        buffer.copy_from_slice(part);
        Ok(())
    }
}

/// Where an upload goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UploadTo {
    /// A new file. Never replaces anything: a name that is taken is [`WriteRefusal::NameTaken`].
    New {
        /// The id it gets: one of [`new_ids`](crate::GoogleDrive::new_ids), stored before.
        id: ItemId,
        /// Where it is to be.
        to: Destination,
    },
    /// New content for a file, while it holds the content we knew. Its name and folder may have
    /// changed meanwhile, and stay.
    Replace {
        /// The file.
        item: ItemId,
        /// What it was when the new content was made from it.
        known: Known,
    },
}

impl UploadTo {
    /// The file's id.
    #[must_use]
    pub fn id(&self) -> &ItemId {
        match self {
            Self::New { id, .. } => id,
            Self::Replace { item, .. } => item,
        }
    }

    pub(crate) fn method(&self) -> Method {
        match self {
            Self::New { .. } => Method::POST,
            Self::Replace { .. } => Method::PATCH,
        }
    }
}

/// One upload: everything needed to do it, and to recognise it after it was done.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Upload {
    /// Where it goes.
    pub to: UploadTo,
    /// The content, hashed before the upload starts.
    pub content: FileContent,
    /// When the file was last modified on this computer.
    pub modified: Option<Timestamp>,
    /// The type of the content, when it is known. Without one Google decides for a new file, and
    /// a file that gets new content keeps its type. Google's own types are left out: they would
    /// turn the file into a document.
    pub mime_type: Option<String>,
}

/// What came of [`MyDrive::start_upload`].
#[derive(Debug)]
pub enum UploadStart {
    /// The session to continue. Store its address and its record before going on.
    Session(Box<UploadSession>),
    /// It ended at once: a small file is sent, the content was there already, or it cannot go
    /// there.
    Ended(Written),
}

/// What came of [`MyDrive::continue_upload`]. The address is of no use afterwards: delete it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UploadEnd {
    /// The upload ended.
    Written(Written),
    /// The session is over (they last a week), or it holds something else than the local file,
    /// and the drive does not have the content: start the upload again, at most
    /// [`MAX_RESTARTS`](crate::MAX_RESTARTS) times in a row for one content. Then report the file and
    /// try much later: Google may refuse it for a reason this crate does not know, and each time
    /// the whole file goes up.
    StartAgain,
}

/// The item an upload became, as Google describes it.
pub(crate) fn made(upload: &Upload, item: Box<Item>) -> Result<Written, Error> {
    match item.content() {
        Some(content) if content == upload.content => Ok(Written::Done(item)),
        Some(_) => {
            tracing::warn!(
                item = item.id.as_str(),
                "an uploaded file is not what was sent"
            );
            Ok(Written::OtherContent(item))
        }
        None => Err(NO_ITEM),
    }
}

/// The `Content-Type` and the body of a request with metadata and content (RFC 2387).
pub(crate) fn multipart(metadata: &Value, content: &[u8]) -> Result<(String, Bytes), Error> {
    // 128 random bits: no content holds them by accident or on purpose.
    let mut random = [0; 16];
    getrandom::fill(&mut random).map_err(|error| Error::Local {
        context: "the system gave no random numbers",
        source: io::Error::other(error),
    })?;
    let boundary = format!("asya-drive-{:032x}", u128::from_ne_bytes(random));
    let mut body = format!(
        "--{boundary}\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n{metadata}\r\n\
         --{boundary}\r\nContent-Type: application/octet-stream\r\n\r\n"
    )
    .into_bytes();
    body.extend_from_slice(content);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    Ok((
        format!("multipart/related; boundary={boundary}"),
        Bytes::from(body),
    ))
}

/// A part to send.
struct Part {
    from: u64,
    /// The most bytes it may have.
    max: u64,
    /// Which try it is since the last progress.
    attempt: u32,
}

/// What stands in a file's history between the version that was known and ours: whether somebody
/// was overtaken by an upload ([`MyDrive::overtaken`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Overtaken {
    /// Ours follows the known version: nobody, by Google's list, which may leave versions out.
    Nobody,
    /// These versions, oldest first, are under ours. They are not lost, and only Google's site can
    /// bring them back.
    Versions(Vec<RevisionId>),
    /// Google's list does not have both versions, so it cannot say. The list may be incomplete, by
    /// Google's own word.
    NotKnown,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawRevisions {
    revisions: Vec<RawRevision>,
    #[serde(default)]
    next_page_token: Option<String>,
}

#[derive(Deserialize)]
struct RawRevision {
    id: String,
}

impl MyDrive {
    pub(crate) fn upload_address(&self, upload: &Upload, kind: &str) -> Result<Url, Error> {
        let path = match &upload.to {
            UploadTo::New { .. } => "upload/drive/v3/files".to_owned(),
            UploadTo::Replace { item, .. } => format!("upload/drive/v3/files/{item}"),
        };
        let query = [
            ("uploadType", kind),
            ("supportsAllDrives", "true"),
            ("fields", FIELDS),
        ];
        self.drive.inner.endpoints.address(&path, &query)
    }

    /// Starts `upload`: a file of at most [`SMALL_UPLOAD_MAX`] bytes is sent whole and ends here,
    /// a larger one gets a session.
    ///
    /// # Errors
    ///
    /// Those of every call, and [`Error::Local`] when `source` cannot be read. The same call again
    /// is safe.
    pub async fn start_upload<S: UploadSource + ?Sized>(
        &self,
        upload: &Upload,
        source: &Arc<S>,
    ) -> Result<UploadStart, Error> {
        if upload.content.size > LARGEST_FILE {
            return Ok(UploadStart::Ended(no(WriteRefusal::TooLarge)));
        }
        if upload.content.size <= SMALL_UPLOAD_MAX {
            let mut reader = Reader::new(Arc::clone(source));
            let content = reader.next(upload.content.size).await?;
            let Some(content) = content.filter(|_| reader.content() == upload.content) else {
                return Ok(UploadStart::Ended(no(WriteRefusal::LocalChanged)));
            };
            return match self.perform(Work::Small(upload, &content)).await? {
                Performed::Written(written) => Ok(UploadStart::Ended(written)),
                Performed::Session(_) => Err(NO_ITEM),
            };
        }
        match self.perform(Work::Session(upload)).await? {
            Performed::Written(written) => Ok(UploadStart::Ended(written)),
            Performed::Session(address) => {
                let url = SessionUrl::new(address)
                    .ok()
                    .filter(|url| url.checked(&self.drive.inner.endpoints).is_some())
                    .ok_or(Error::InvalidResponse {
                        reason: "an upload session has no address that can be used",
                    })?;
                let record = UploadRecord::new(upload);
                Ok(UploadStart::Session(Box::new(UploadSession::new(
                    url, record,
                ))))
            }
        }
    }

    /// Sends what `session` does not have yet of its file, checks what Google made of it, and
    /// says how it ended.
    ///
    /// `progress` is called **before** each part goes out; store the record with the address
    /// before it returns. Dropping the future is safe at any point: the session stays, and can be
    /// continued as it is or from its stored address and record.
    ///
    /// # Errors
    ///
    /// The session is still good ([`Error::Offline`], [`Error::Throttled`], …, and
    /// [`Error::InvalidResponse`] when Google's refusals never came whole): keep its address
    /// and continue later. [`Error::Local`] when the local file cannot be read.
    /// [`Error::InvalidResponse`] when Google goes on taking nothing of what is sent: said again
    /// later, delete the address and start the upload again, which counts as an
    /// [`UploadEnd::StartAgain`].
    pub async fn continue_upload<S: UploadSource + ?Sized>(
        &self,
        session: &mut UploadSession,
        source: &Arc<S>,
        progress: &(dyn Fn(&UploadRecord) + Send + Sync),
    ) -> Result<UploadEnd, Error> {
        let mut reader = Reader::new(Arc::clone(source));
        let mut part_max = PART_MAX;
        // The furthest Google got, and how often in a row it got no further.
        let mut best = 0;
        let mut stalls = 0;
        let mut step = if std::mem::replace(&mut session.fresh, false) {
            Step::At(0)
        } else {
            self.stands(session, 1).await?
        };
        loop {
            step = match step {
                Step::End(end) => return Ok(end),
                Step::At(from) if from < session.record.upload.content.size => {
                    if from > best {
                        best = from;
                        stalls = 0;
                    }
                    let part = Part {
                        from,
                        max: part_max,
                        attempt: stalls + 1,
                    };
                    self.send_part(session, &mut reader, part, progress).await?
                }
                // It ended, or claims to have everything and made nothing of it.
                Step::At(_) | Step::Over => match self.look_upload(&session.record.upload).await? {
                    Err(written) => return Ok(UploadEnd::Written(written)),
                    Ok(_) => return Ok(UploadEnd::StartAgain),
                },
                Step::Stalled(error) => {
                    stalls += 1;
                    if stalls >= MAX_ATTEMPTS {
                        if is_unheard(&error)
                            && let Err(written) = self.look_upload(&session.record.upload).await?
                        {
                            return Ok(UploadEnd::Written(written));
                        }
                        return Err(error);
                    }
                    if matches!(&error, Error::Offline { source } if source.is_timeout()) {
                        // The connection is too slow for parts of this size.
                        part_max = smaller(part_max);
                    }
                    tracing::debug!(stalls, "asking an upload session where it stands");
                    self.drive.back_off(stalls).await;
                    self.stands(session, stalls + 1).await?
                }
            };
        }
    }

    /// Sends `part`.
    async fn send_part<S: UploadSource + ?Sized>(
        &self,
        session: &mut UploadSession,
        reader: &mut Reader<S>,
        Part { from, max, attempt }: Part,
        progress: &(dyn Fn(&UploadRecord) + Send + Sync),
    ) -> Result<Step, Error> {
        let whole = session.record.upload.content;
        if !reader.stand_at(from, &session.record).await? {
            tracing::info!("an upload session holds something else than the local file");
            return Ok(Step::End(UploadEnd::StartAgain));
        }
        let sent = reader.content();
        let length = part_length(from, whole.size, max);
        let is_last = from + length == whole.size;
        let part = reader.next(length).await?;
        let Some(part) = part.filter(|_| !is_last || reader.content() == whole) else {
            let refusal = no(WriteRefusal::LocalChanged);
            return Ok(Step::End(UploadEnd::Written(refusal)));
        };
        session.record.sent = sent;
        session.record.sending = reader.content();
        progress(&session.record);
        self.drive.wait_out().await?;
        let _permit = self.drive.inner.writes.acquire().await.ok();
        if is_last && let Err(written) = self.look_upload(&session.record.upload).await? {
            return Ok(Step::End(UploadEnd::Written(written)));
        }
        self.put(session, part, Some(from), attempt).await
    }

    /// Whether `ours`, the version an [`UploadTo::Replace`] made of the file, took the place of
    /// another one than `known` (`revisions.list`, oldest first): somebody saved the file in the
    /// moment of the last request.
    ///
    /// Asked after every replacement, since the upload cannot tell. Google keeps old versions for
    /// about 30 days, but the user has to be told.
    ///
    /// # Errors
    ///
    /// Those of every call.
    pub async fn overtaken(
        &self,
        item: &ItemId,
        known: &RevisionId,
        ours: &RevisionId,
    ) -> Result<Overtaken, Error> {
        /// Google keeps at most a few hundred versions of a file.
        const MAX_PAGES: usize = 20;
        const INVALID: Error = Error::InvalidResponse {
            reason: "a file's history is not valid",
        };
        let path = format!("drive/v3/files/{item}/revisions");
        let mut token: Option<String> = None;
        // What follows the known version, once that was seen.
        let mut between: Option<Vec<RevisionId>> = None;
        for _ in 0..MAX_PAGES {
            let mut query = vec![
                ("pageSize", "1000"),
                ("fields", "nextPageToken,revisions(id)"),
            ];
            query.extend(token.as_deref().map(|token| ("pageToken", token)));
            let url = self.drive.inner.endpoints.address(&path, &query)?;
            let body = self.drive.read_ok(url, BODY_CAP).await?;
            let page: RawRevisions = serde_json::from_slice(&body).map_err(|_| INVALID)?;
            for found in page.revisions {
                let found = RevisionId::new(&found.id).map_err(|_| INVALID)?;
                if found == *ours {
                    return Ok(match between {
                        None => Overtaken::NotKnown,
                        Some(versions) if versions.is_empty() => Overtaken::Nobody,
                        Some(versions) => Overtaken::Versions(versions),
                    });
                }
                if found == *known {
                    between = Some(Vec::new());
                } else if let Some(between) = &mut between {
                    between.push(found);
                }
            }
            match page.next_page_token.filter(|next| !next.is_empty()) {
                Some(next) => token = Some(next),
                None => return Ok(Overtaken::NotKnown),
            }
        }
        Ok(Overtaken::NotKnown)
    }
}

/// How long the part from `from` on is: whole units, and what is left for the last part is one
/// unit at most, so that little time passes between the look at the drive and its end.
fn part_length(from: u64, size: u64, part_max: u64) -> u64 {
    let rest = size - from;
    if rest <= PART_UNIT {
        return rest;
    }
    // What leaves at least one byte for the last part.
    let whole = (rest - 1) / PART_UNIT * PART_UNIT;
    whole.min(part_max)
}

/// The next smaller size of part, for a connection that took too long for this one.
fn smaller(part_max: u64) -> u64 {
    (part_max / 2 / PART_UNIT * PART_UNIT).max(PART_UNIT)
}

/// Reads the content piece by piece. Its hash is always that of what was handed out for the
/// beginning of the file, not of what the file holds by now.
struct Reader<S: ?Sized> {
    source: Arc<S>,
    hasher: Md5Hasher,
    /// Before the last piece, and that piece: Google may have taken some of it only.
    before: Md5Hasher,
    last: Bytes,
}

impl<S: UploadSource + ?Sized> Reader<S> {
    fn new(source: Arc<S>) -> Self {
        Self {
            source,
            hasher: Md5Hasher::new(),
            before: Md5Hasher::new(),
            last: Bytes::new(),
        }
    }

    /// The beginning of the file up to here.
    fn content(&self) -> FileContent {
        FileContent::hashed(&self.hasher)
    }

    /// Goes to `from`, where Google stands; `false` when it cannot be shown that it has the
    /// beginning of this file up to there.
    async fn stand_at(&mut self, from: u64, record: &UploadRecord) -> Result<bool, Error> {
        if from == self.hasher.byte_count() {
            return Ok(true);
        }
        if from == 0 {
            *self = Self::new(Arc::clone(&self.source));
            return Ok(true);
        }
        if let Some(taken) = from.checked_sub(self.before.byte_count())
            && let Some(taken) = usize::try_from(taken)
                .ok()
                .and_then(|to| self.last.get(..to))
        {
            let mut hasher = self.before.clone();
            hasher.update(taken);
            self.hasher = hasher;
            self.last = self.last.slice(..taken.len());
            return Ok(true);
        }
        if self.hasher.byte_count() > 0 {
            // This run sent something else since.
            return Ok(false);
        }
        // Sent by an earlier run. The record knows the hash of what was sent up to two places;
        // when the local file has it up to one at or behind `from`, it has it up to `from`.
        let known = [record.sent, record.sending]
            .into_iter()
            .find(|known| known.size >= from);
        let Some(known) = known else {
            return Ok(false);
        };
        if !self.read_to(from).await? {
            return Ok(false);
        }
        let here = self.hasher.clone();
        if !self.read_to(known.size).await? || self.content() != known {
            return Ok(false);
        }
        self.hasher = here;
        // The piece read last may lie behind `from`.
        self.before = self.hasher.clone();
        self.last = Bytes::new();
        Ok(true)
    }

    async fn read_to(&mut self, end: u64) -> Result<bool, Error> {
        while self.hasher.byte_count() < end {
            let length = (end - self.hasher.byte_count()).min(PART_MAX);
            if self.next(length).await?.is_none() {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// The next `length` bytes, hashed; `None` when the content ends earlier. Off the runtime's
    /// threads.
    async fn next(&mut self, length: u64) -> Result<Option<Bytes>, Error> {
        let source = Arc::clone(&self.source);
        let mut hasher = self.hasher.clone();
        let read = tokio::task::spawn_blocking(move || {
            // At most PART_MAX.
            let length = usize::try_from(length).map_err(io::Error::other)?;
            let mut buffer = vec![0; length];
            source.read_exact_at(&mut buffer, hasher.byte_count())?;
            hasher.update(&buffer);
            Ok((Bytes::from(buffer), hasher))
        })
        .await
        .unwrap_or_else(|panic| Err(io::Error::other(panic)));
        match read {
            Ok((bytes, hasher)) => {
                self.before = std::mem::replace(&mut self.hasher, hasher);
                self.last = bytes.clone();
                Ok(Some(bytes))
            }
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => Ok(None),
            Err(source) => Err(Error::Local {
                context: "the file to upload could not be read",
                source,
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::names::Name;
    use proptest::prelude::*;
    use serde_json::json;

    #[test]
    fn parts_shrink_to_one_unit_and_stay_whole_units() {
        let mut units = Vec::new();
        let mut part_max = PART_MAX;
        while part_max > PART_UNIT {
            part_max = smaller(part_max);
            units.push(part_max / PART_UNIT);
            assert_eq!(part_max % PART_UNIT, 0);
        }
        assert_eq!(units, [16, 8, 4, 2, 1]);
        assert_eq!(smaller(PART_UNIT), PART_UNIT);
    }

    #[test]
    fn a_body_of_two_parts_ends_each_with_its_boundary() {
        let (content_type, body) = multipart(&json!({ "name": "a" }), b"\r\nx").unwrap();
        let boundary = content_type
            .strip_prefix("multipart/related; boundary=")
            .unwrap();
        assert!(boundary.len() <= 70);
        assert_eq!(
            String::from_utf8(body.to_vec()).unwrap(),
            format!(
                "--{boundary}\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n\
                 {{\"name\":\"a\"}}\r\n--{boundary}\r\nContent-Type: application/octet-stream\
                 \r\n\r\n\r\nx\r\n--{boundary}--\r\n"
            )
        );
        let (other, _) = multipart(&json!({}), b"").unwrap();
        assert_ne!(other, content_type);
    }

    fn record(content: &[u8]) -> UploadRecord {
        UploadRecord::new(&Upload {
            to: UploadTo::New {
                id: ItemId::new("N").unwrap(),
                to: Destination {
                    parent: ItemId::new("P").unwrap(),
                    name: Name::new("n"),
                },
            },
            content: FileContent::of(content),
            modified: None,
            mime_type: None,
        })
    }

    fn run<T>(future: impl Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(future)
    }

    proptest! {
        #[test]
        fn parts_follow_googles_rules(
            size in 1..200_u64 << 20,
            start in any::<u64>(),
            units in 1..=32_u64,
        ) {
            let mut at = start % size;
            while at < size {
                let length = part_length(at, size, units * PART_UNIT);
                prop_assert!((1..=units * PART_UNIT).contains(&length));
                if at + length < size {
                    prop_assert_eq!(length % PART_UNIT, 0);
                } else {
                    prop_assert!(length <= PART_UNIT);
                }
                at += length;
            }
            prop_assert_eq!(at, size);
        }

        /// After a restart: wherever Google stands, the reader goes on only behind a beginning
        /// that is the one that was sent, and then with the right hash.
        #[test]
        fn a_restart_continues_only_what_was_sent(
            content in proptest::collection::vec(any::<u8>(), 1..300),
            cuts in (any::<prop::sample::Index>(), any::<prop::sample::Index>()),
            stands in 0..400_usize,
            changed in proptest::option::of(any::<prop::sample::Index>()),
        ) {
            let mut ends = [cuts.0.index(content.len()), cuts.1.index(content.len())];
            ends.sort_unstable();
            let mut record = record(&content);
            record.sent = FileContent::of(&content[..ends[0]]);
            record.sending = FileContent::of(&content[..ends[1]]);
            let mut local = content.clone();
            if let Some(at) = changed {
                let at = at.index(local.len());
                local[at] ^= 1;
            }
            let mut reader = Reader::new(Arc::new(local.clone()));
            let from = u64::try_from(stands).unwrap();
            let goes_on = run(reader.stand_at(from, &record)).unwrap();
            if goes_on {
                prop_assert!(stands <= ends[1]);
                prop_assert_eq!(&local[..stands], &content[..stands]);
                prop_assert_eq!(reader.content(), FileContent::of(&content[..stands]));
                if stands < local.len() {
                    let next = run(reader.next(1)).unwrap().unwrap();
                    prop_assert_eq!(&next[..], &local[stands..=stands]);
                }
            } else {
                prop_assert!(stands > ends[1] || local != content);
            }
        }

        /// In one run: Google may take any beginning of the last piece.
        #[test]
        fn a_piece_taken_in_part_is_continued(
            content in proptest::collection::vec(any::<u8>(), 2..300),
            first in any::<prop::sample::Index>(),
            taken in any::<prop::sample::Index>(),
        ) {
            let first = first.index(content.len() - 1) + 1;
            let taken = first + taken.index(content.len() - first + 1);
            let record = record(&content);
            let mut reader = Reader::new(Arc::new(content.clone()));
            run(async {
                reader.next(first as u64).await.unwrap().unwrap();
                reader.next((content.len() - first) as u64).await.unwrap();
                assert!(reader.stand_at(taken as u64, &record).await.unwrap());
            });
            prop_assert_eq!(reader.content(), FileContent::of(&content[..taken]));
        }
    }
}
