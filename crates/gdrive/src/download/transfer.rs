//! One download at work: asking for the content, going on after a break, and the checks.

use std::pin::Pin;
use std::time::{Duration, Instant, SystemTime};

use reqwest::header::{ACCEPT_ENCODING, CONTENT_ENCODING, CONTENT_RANGE, HeaderMap, RANGE};
use reqwest::{Response, StatusCode};
use tokio::io::{AsyncWrite, AsyncWriteExt as _};

use super::{Checked, DownloadError, Downloaded, FileVersion, Partial, Progress, Refusal, State};
use crate::client::Key;
use crate::endpoints::Timing;
use crate::error::{Error, Failure};
use crate::hash::FileContent;
use crate::http::{self, MAX_ATTEMPTS};
use crate::ids::ItemId;
use crate::items::Item;
use crate::my_drive::{ItemAnswer, MyDrive};

/// `future`, unless `cancel` completes first.
pub(super) async fn or_cancel<T>(
    cancel: Pin<&mut (impl Future<Output = ()> + ?Sized)>,
    future: impl Future<Output = T>,
) -> Result<T, DownloadError> {
    tokio::select! {
        biased;
        () = cancel => Err(DownloadError::Cancelled),
        done = future => Ok(done),
    }
}

/// `Content-Range` of an answer with a part: `bytes 5-9/10`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ContentRange {
    pub(crate) start: u64,
    pub(crate) end: u64,
    pub(crate) total: Option<u64>,
}

impl ContentRange {
    /// `None` when it is not one that makes sense.
    pub(crate) fn parse(text: &str) -> Option<Self> {
        let number = |text: &str| {
            let is_number = !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
            is_number.then(|| text.parse().ok()).flatten()
        };
        let (range, total) = text.trim().strip_prefix("bytes ")?.split_once('/')?;
        let (start, end) = range.split_once('-')?;
        let range = Self {
            start: number(start)?,
            end: number(end)?,
            total: if total == "*" {
                None
            } else {
                Some(number(total)?)
            },
        };
        let fits = range.start <= range.end && range.total.is_none_or(|total| range.end < total);
        fits.then_some(range)
    }

    fn of(headers: &HeaderMap) -> Option<Self> {
        Self::parse(headers.get(CONTENT_RANGE)?.to_str().ok()?)
    }
}

/// The slowest a download may be. A host that sends a byte now and then never stalls and never
/// ends either.
struct Pace {
    least: u64,
    window: Duration,
    /// How long the host has been waited for in this window, and what it sent.
    waited: Duration,
    bytes: u64,
}

impl Pace {
    fn new(timing: &Timing) -> Self {
        let (least, window) = timing.slowest;
        Self {
            least,
            window,
            waited: Duration::ZERO,
            bytes: 0,
        }
    }

    /// Counts a piece that took `waited`; `false` when too little came in a whole window.
    fn keeps_up(&mut self, waited: Duration, bytes: usize) -> bool {
        self.waited += waited;
        self.bytes = self
            .bytes
            .saturating_add(u64::try_from(bytes).unwrap_or(u64::MAX));
        if self.waited < self.window {
            return true;
        }
        let enough = self.bytes >= self.least;
        self.waited = Duration::ZERO;
        self.bytes = 0;
        enough
    }
}

/// How one answer ended.
enum End {
    /// The server says that this was all.
    All,
    /// It broke, for this reason; the rest can be asked for.
    Broken(DownloadError),
    /// Nothing came; the account was asked to wait, or has another token now.
    Again,
}

pub(super) struct Transfer<'a, W: ?Sized, P, C> {
    drive: &'a MyDrive,
    id: &'a ItemId,
    version: &'a FileVersion,
    partial: &'a mut Partial,
    writer: &'a mut W,
    progress: P,
    cancel: Pin<&'a mut C>,
    pace: Pace,
    /// Whether the token was refused since the last byte came.
    renewed: bool,
}

impl<'a, W, P, C> Transfer<'a, W, P, C>
where
    W: AsyncWrite + Unpin + Send + ?Sized,
    P: FnMut(Progress) + Send,
    C: Future<Output = ()> + Send,
{
    pub(super) fn new(
        drive: &'a MyDrive,
        id: &'a ItemId,
        version: &'a FileVersion,
        partial: &'a mut Partial,
        writer: &'a mut W,
        progress: P,
        cancel: Pin<&'a mut C>,
    ) -> Self {
        Self {
            pace: Pace::new(drive.drive.timing()),
            drive,
            id,
            version,
            partial,
            writer,
            progress,
            cancel,
            renewed: false,
        }
    }

    pub(super) fn is_good(&self) -> bool {
        self.partial.can_continue()
    }

    pub(super) async fn run(&mut self) -> Result<Downloaded, DownloadError> {
        let expected = self.version.content();
        if expected.is_none() {
            self.bind_to_revision().await?;
        }
        let mut failures = 0;
        loop {
            let received = self.partial.received();
            if let Some(expected) = expected
                && received >= expected.size
            {
                return self.check(expected).await;
            }
            if expected.is_none() && received > 0 && self.version.size == Some(received) {
                // An earlier call wrote the last byte and did not get to the check.
                return self.check_revision().await;
            }
            let end = self.answer(failures + 1).await?;
            let failed = match end {
                End::All if expected.is_none() => return self.check_revision().await,
                End::All if expected.is_some_and(|e| self.partial.received() >= e.size) => continue,
                // It ended before the size Google itself gives.
                End::All => DownloadError::Interrupted,
                End::Broken(error) => error,
                End::Again => {
                    failures += 1;
                    if failures >= MAX_ATTEMPTS {
                        return Err(Error::Throttled {
                            retry_after: self.drive.drive.inner.throttle.remaining(),
                        }
                        .into());
                    }
                    continue;
                }
            };
            if self.partial.received() > received {
                failures = 0;
            }
            failures += 1;
            if failures >= MAX_ATTEMPTS {
                return Err(failed);
            }
            tracing::debug!(
                item = self.id.as_str(),
                received = self.partial.received(),
                failures,
                "a download broke off, going on"
            );
            or_cancel(self.cancel.as_mut(), self.drive.drive.back_off(failures)).await?;
        }
    }

    /// Without a hash: the revision wanted has to be there now, and be the one that what is
    /// written came from.
    async fn bind_to_revision(&mut self) -> Result<(), DownloadError> {
        if self.version.revision.is_none() {
            return Err(refused(Refusal::NotDescribed, None));
        }
        self.look().await?;
        if self.partial.received() > 0 && self.partial.revision != self.version.revision {
            return Err(DownloadError::PartialUnusable);
        }
        self.partial.revision.clone_from(&self.version.revision);
        Ok(())
    }

    /// The item as it is now: `Ok` when its content is still the wanted version.
    async fn look(&mut self) -> Result<Item, DownloadError> {
        let item = match or_cancel(self.cancel.as_mut(), self.drive.item(self.id)).await?? {
            // What is in the trash still has its content, and is still this file.
            ItemAnswer::Present(item) | ItemAnswer::Trashed(item) => item,
            ItemAnswer::Outside(_) => return Err(DownloadError::Outside),
            ItemAnswer::Gone => return Err(DownloadError::Gone),
        };
        let current = FileVersion::of(&item).ok_or_else(|| refused(Refusal::NotAFile, None))?;
        if self.version.same_content(&current) {
            Ok(*item)
        } else {
            Err(DownloadError::Changed {
                current: Box::new(current),
            })
        }
    }

    async fn check(&mut self, expected: FileContent) -> Result<Downloaded, DownloadError> {
        let got = FileContent::hashed(&self.partial.hasher);
        if got == expected {
            return Ok(Downloaded {
                size: got.size,
                hash: got.hash,
                checked: Checked::Hash,
            });
        }
        Err(self.wrong_bytes().await)
    }

    async fn check_revision(&mut self) -> Result<Downloaded, DownloadError> {
        let got = FileContent::hashed(&self.partial.hasher);
        // Without this look the bytes are nobody's. Broken off or cancelled, it is made again by the
        // next call.
        self.look().await?;
        if self.version.size.is_some_and(|size| size != got.size) {
            return Err(self.wrong_bytes().await);
        }
        Ok(Downloaded {
            size: got.size,
            hash: got.hash,
            checked: Checked::RevisionOnly,
        })
    }

    /// What is written is not the version wanted: why.
    async fn wrong_bytes(&mut self) -> DownloadError {
        self.partial.state = State::Damaged;
        tracing::debug!(
            item = self.id.as_str(),
            "the bytes are not the version wanted"
        );
        match self.look().await {
            Err(error) => error,
            // Pieces of two moments, or a damaged temporary file: start again.
            Ok(_) if self.partial.read_back || self.partial.answers > 1 => {
                DownloadError::PartialUnusable
            }
            Ok(_) => DownloadError::ContentDiffers,
        }
    }

    /// The server says that the content has another length than the version wanted, or no byte
    /// behind what is written.
    async fn wrong_length(&mut self) -> DownloadError {
        match self.look().await {
            Err(error) => error,
            // Google does not say how long it is, so what is written may be all of it, or too much.
            Ok(_) if self.version.size.is_none() => DownloadError::PartialUnusable,
            Ok(_) => DownloadError::ContentDiffers,
        }
    }

    /// Asks once for what is missing, and writes what comes.
    async fn answer(&mut self, attempt: u32) -> Result<End, DownloadError> {
        let drive = &self.drive.drive;
        let from = self.partial.received();
        or_cancel(self.cancel.as_mut(), drive.wait_out()).await??;
        let key = or_cancel(self.cancel.as_mut(), drive.key()).await??;
        let query = [("alt", "media"), ("supportsAllDrives", "true")];
        let path = format!("drive/v3/files/{}", self.id);
        let url = drive.inner.endpoints.address(&path, &query)?;
        let mut request = drive
            .inner
            .http
            .get(url)
            // The bytes as they are stored: those are what is counted and hashed.
            .header(ACCEPT_ENCODING, "identity");
        if from > 0 {
            request = request.header(RANGE, format!("bytes={from}-"));
        }
        let patience = drive.timing().patience;
        let sent = tokio::time::timeout(patience, key.sign(request).send());
        let response = match or_cancel(self.cancel.as_mut(), sent).await? {
            Ok(Ok(response)) => response,
            Ok(Err(error)) => return Ok(End::Broken(Error::offline(error).into())),
            Err(_) => return Ok(End::Broken(DownloadError::Interrupted)),
        };
        match response.status() {
            StatusCode::OK => self.write(response, from, 0, None).await,
            StatusCode::PARTIAL_CONTENT => {
                let Some(range) = ContentRange::of(response.headers()) else {
                    return Err(BAD_RANGE.into());
                };
                if range.start != from {
                    return Err(BAD_RANGE.into());
                }
                self.write(response, 0, from, range.total).await
            }
            StatusCode::RANGE_NOT_SATISFIABLE if from > 0 => Err(self.wrong_length().await),
            _ => {
                let asked = http::retry_after(response.headers(), SystemTime::now());
                let status = response.status().as_u16();
                let read = tokio::time::timeout(patience, http::read_failure(response));
                let read = or_cancel(self.cancel.as_mut(), read).await?;
                let failure = match read {
                    Ok(Ok(failure)) => failure,
                    Err(_) if http::says_enough(status) => Failure::parse(status, b""),
                    // Nobody knows whether it is "slower" or "no".
                    Ok(Err(_)) | Err(_) => return Ok(End::Broken(DownloadError::Interrupted)),
                };
                self.failure(failure, asked, &key, attempt).await
            }
        }
    }

    async fn failure(
        &mut self,
        failure: Failure,
        asked: Option<Duration>,
        key: &Key,
        attempt: u32,
    ) -> Result<End, DownloadError> {
        let drive = &self.drive.drive;
        if failure.status == 401 {
            let renew = drive.renew(key, &mut self.renewed, failure);
            or_cancel(self.cancel.as_mut(), renew).await??;
            return Ok(End::Again);
        }
        if failure.is_rate_limit() || (failure.status == 503 && asked.is_some()) {
            let wait = drive.slow_down(&failure, asked, attempt);
            if wait > drive.timing().retry.max_retry_after {
                return Err(Error::Throttled {
                    retry_after: Some(wait),
                }
                .into());
            }
            return Ok(End::Again);
        }
        if http::may_pass(failure.status) {
            return Ok(End::Broken(failure.into_error().into()));
        }
        if failure.status == 404 {
            // The item says whether it is gone; when it is there, the refusal is Google's fault.
            return Err(match self.look().await {
                Err(error) => error,
                Ok(_) => failure.into_error().into(),
            });
        }
        if failure.status == 403 && !failure.is_about_the_account() {
            let refusal = if failure.says(&["cannotDownloadAbusiveFile"]) {
                Refusal::Abusive
            } else if failure.says(&["fileNotDownloadable"]) {
                Refusal::NotAFile
            } else if failure.says(&["downloadQuotaExceeded"]) {
                Refusal::QuotaExceeded
            } else {
                Refusal::NotAllowed
            };
            tracing::debug!(
                item = self.id.as_str(),
                reason = failure.reason(),
                "Google does not give a file's content"
            );
            return Err(refused(refusal, Some(&failure)));
        }
        Err(failure.into_error().into())
    }

    /// Writes an answer's body without its first `skip` bytes, which are written already: a server
    /// may ignore a range and send the whole. The body starts at byte `start` of the content.
    async fn write(
        &mut self,
        mut response: Response,
        mut skip: u64,
        start: u64,
        total: Option<u64>,
    ) -> Result<End, DownloadError> {
        if (response.headers().get(CONTENT_ENCODING)).is_some_and(|coding| coding != "identity") {
            // Its length and hash would be of something else than the file.
            return Err(Error::InvalidResponse {
                reason: "a file's content came encoded",
            }
            .into());
        }
        let length = response
            .content_length()
            .map(|length| start.saturating_add(length));
        let total = total.or(length);
        if let (Some(total), Some(size)) = (total, self.version.size)
            && total != size
        {
            return Err(self.wrong_length().await);
        }
        let patience = self.drive.drive.timing().patience;
        let mut is_new = true;
        loop {
            let started = Instant::now();
            let next = tokio::time::timeout(patience, response.chunk());
            let mut piece = match or_cancel(self.cancel.as_mut(), next).await? {
                Ok(Ok(Some(piece))) => piece,
                // A server that said how much would come has broken off when less did.
                Ok(Ok(None)) if total.is_some_and(|total| self.partial.received() < total) => {
                    return Ok(End::Broken(DownloadError::Interrupted));
                }
                Ok(Ok(None)) => return Ok(End::All),
                Ok(Err(_)) | Err(_) => return Ok(End::Broken(DownloadError::Interrupted)),
            };
            if !self.pace.keeps_up(started.elapsed(), piece.len()) {
                return Err(DownloadError::Interrupted);
            }
            if skip > 0 {
                let known = usize::try_from(skip).unwrap_or(usize::MAX).min(piece.len());
                skip -= u64::try_from(known).unwrap_or(skip);
                piece = piece.split_off(known);
            }
            if piece.is_empty() {
                continue;
            }
            if is_new {
                is_new = false;
                self.renewed = false;
                self.partial.answers = self.partial.answers.saturating_add(1);
            }
            let after = u64::try_from(piece.len())
                .ok()
                .and_then(|length| self.partial.received().checked_add(length));
            if let Some(size) = self.version.size
                && after.is_none_or(|after| after > size)
            {
                return Err(self.wrong_bytes().await);
            }
            // Dropped or failed in the middle, the writer may hold a part of the piece.
            self.partial.state = State::Damaged;
            (self.writer.write_all(&piece).await).map_err(DownloadError::Write)?;
            self.partial.hasher.update(&piece);
            self.partial.state = State::Good;
            (self.progress)(Progress {
                received: self.partial.received(),
                total: self.version.size.or(total),
            });
        }
    }

    pub(super) async fn flush(&mut self) -> Result<(), DownloadError> {
        let before = std::mem::replace(&mut self.partial.state, State::Damaged);
        self.writer.flush().await.map_err(DownloadError::Write)?;
        self.partial.state = before;
        Ok(())
    }
}

const BAD_RANGE: Error = Error::InvalidResponse {
    reason: "another part of the file came than was asked for",
};

fn refused(refusal: Refusal, failure: Option<&Failure>) -> DownloadError {
    DownloadError::Refused {
        refusal,
        details: failure.map(|failure| Box::new(failure.details())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn a_content_range_makes_sense_or_is_none() {
        let range = |start, end, total| Some(ContentRange { start, end, total });
        for (text, expected) in [
            ("bytes 5-9/10", range(5, 9, Some(10))),
            ("bytes 0-0/1", range(0, 0, Some(1))),
            ("bytes 5-9/*", range(5, 9, None)),
            ("bytes 5-10/10", None),
            ("bytes 9-5/10", None),
            ("bytes */10", None),
            ("bytes +5-9/10", None),
            ("items 5-9/10", None),
            ("bytes 5-99999999999999999999/*", None),
            ("", None),
        ] {
            assert_eq!(ContentRange::parse(text), expected, "{text}");
        }
    }

    #[test]
    fn a_trickle_does_not_keep_up() {
        let mut pace = Pace {
            least: 100,
            window: Duration::from_secs(3),
            waited: Duration::ZERO,
            bytes: 0,
        };
        let second = Duration::from_secs(1);
        assert!(pace.keeps_up(second, 1) && pace.keeps_up(second, 1));
        assert!(!pace.keeps_up(second, 1));
        assert!(pace.keeps_up(second, 50) && pace.keeps_up(second, 0));
        assert!(pace.keeps_up(second, 50));
    }

    proptest! {
        #[test]
        fn content_ranges_never_panic(text in "(bytes )?[0-9*/ -]{0,40}") {
            if let Some(range) = ContentRange::parse(&text) {
                prop_assert!(range.start <= range.end);
            }
        }
    }
}
