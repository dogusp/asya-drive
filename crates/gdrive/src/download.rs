//! Fetching a file's content (ARCHITECTURE §5, "Google Drive, downloads").
//!
//! [`MyDrive::download`] writes the bytes of one version of a file to a writer and says "done"
//! only when they are that version's. Google sends what the file holds *now* (`alt=media`), and
//! does not say with the bytes which version that is. What binds them to one:
//!
//! - **the MD5**, which Google gives for every file with content: size and hash of the whole are
//!   checked at the end, so pieces of several answers, and what a restart left on the disk, are
//!   proven together or not taken;
//! - without one, **the revision**: read before the first byte and after the last. The same both
//!   times, nothing else was there in between. What an earlier call wrote cannot be shown to belong
//!   to it unless the same [`Partial`] remembers it.
//!
//! # What the caller does with the partial file
//!
//! [`PartialFile`] does all of this for a [`std::fs::File`]. A caller with a writer of its own
//!
//! - gives a writer standing at byte [`Partial::received`] of a temporary file, never the user's;
//! - after `Ok`, checks that the file's length is [`Downloaded::size`], syncs it, and only then
//!   renames it into place;
//! - after an error, asks [`Partial::can_continue`]: `true` means that the same [`Partial`] and
//!   writer go on, now or later; `false` means cutting the file to nothing, moving the writer to
//!   its start and [`Partial::new`];
//! - after a restart, reads the temporary file from its start through an [`Md5Hasher`] and goes on
//!   with [`Partial::from_written`];
//! - starts one version again at most [`MAX_RESTARTS`] times, then reports the file and waits for
//!   the item to change.

mod file;
mod transfer;

use std::fmt;
use std::io;
use std::pin::pin;

use tokio::io::AsyncWrite;

use crate::error::{Error, ProviderDetails};
use crate::hash::{FileContent, Md5Hash, Md5Hasher};
use crate::ids::{ItemId, RevisionId};
use crate::items::{FileHash, Item, ItemKind};
use crate::my_drive::MyDrive;

pub use file::PartialFile;
#[cfg(feature = "fuzzing")]
pub(crate) use transfer::ContentRange;
use transfer::{Transfer, or_cancel};

/// How often one version of a file is started again from nothing at most, for the caller that
/// counts.
pub const MAX_RESTARTS: u32 = 3;

/// One version of a file: what Google says of its content.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileVersion {
    /// Its size in bytes.
    pub size: Option<u64>,
    /// Its MD5, or why there is none.
    pub hash: FileHash,
    /// The id of this content.
    pub revision: Option<RevisionId>,
}

impl FileVersion {
    /// The version `item` describes; `None` unless it is a file.
    #[must_use]
    pub fn of(item: &Item) -> Option<Self> {
        let ItemKind::File { hash, revision, .. } = &item.kind else {
            return None;
        };
        Some(Self {
            size: item.size,
            hash: *hash,
            revision: revision.clone(),
        })
    }

    /// Size and hash, when both are known.
    #[must_use]
    pub fn content(&self) -> Option<FileContent> {
        Some(FileContent {
            size: self.size?,
            hash: self.hash.known()?,
        })
    }

    /// Whether both are known to be the same content. Two known sizes that differ are not; then
    /// the hash decides, or without one the revision. With neither the answer is `false`: not
    /// known to be the same.
    #[must_use]
    pub fn same_content(&self, other: &Self) -> bool {
        if let (Some(a), Some(b)) = (self.size, other.size)
            && a != b
        {
            return false;
        }
        if let (Some(a), Some(b)) = (self.hash.known(), other.hash.known()) {
            return a == b;
        }
        matches!((&self.revision, &other.revision), (Some(a), Some(b)) if a == b)
    }
}

/// What of a file has been written so far. Kept across calls to [`MyDrive::download`], which go on
/// where it ends; there is one for each file being written, so it cannot be cloned.
pub struct Partial {
    /// Everything written.
    hasher: Md5Hasher,
    /// How many answers the bytes came from.
    answers: u32,
    /// Whether some were read back from a file, and nobody remembers where they came from.
    read_back: bool,
    /// The revision that was there before the first byte, when there was no hash to go by.
    revision: Option<RevisionId>,
    state: State,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    /// The writer holds exactly the bytes counted, and nothing says that they are wrong.
    Good,
    /// The bytes are wrong, or the writer may hold something else than is counted.
    Damaged,
    /// The download is finished.
    Finished,
}

impl Partial {
    /// Nothing written yet.
    #[must_use]
    pub fn new() -> Self {
        Self::from_written(Md5Hasher::new())
    }

    /// The bytes a temporary file holds, read back from it through `hasher`.
    #[must_use]
    pub fn from_written(hasher: Md5Hasher) -> Self {
        Self {
            answers: 0,
            read_back: hasher.byte_count() > 0,
            hasher,
            revision: None,
            state: State::Good,
        }
    }

    /// How many bytes are written.
    #[must_use]
    pub fn received(&self) -> u64 {
        self.hasher.byte_count()
    }

    /// Whether a download can go on from here: the one question to ask after an error.
    #[must_use]
    pub fn can_continue(&self) -> bool {
        self.state == State::Good
    }
}

impl Default for Partial {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for Partial {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Partial")
            .field("received", &self.received())
            .field("can_continue", &self.can_continue())
            .finish_non_exhaustive()
    }
}

/// How far a download is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    /// Bytes written, those of earlier calls included.
    pub received: u64,
    /// How many there will be, when Google says.
    pub total: Option<u64>,
}

/// A finished download.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Downloaded {
    /// Bytes written in all: what the temporary file's length has to be.
    pub size: u64,
    /// Their hash, computed here.
    pub hash: Md5Hash,
    /// What the bytes were checked against.
    pub checked: Checked,
}

/// What a finished download was checked against.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Checked {
    /// Size and MD5, both Google's.
    Hash,
    /// Google gives no usable MD5 for the file: the same revision was there before and after, and
    /// the size is right if Google gave one.
    RevisionOnly,
}

/// Why Google does not give a file's content. None of these is a fault of the local copy, and
/// none says that the file is gone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Refusal {
    /// Google takes it for malware or spam (`cannotDownloadAbusiveFile`). Its owner can fetch it
    /// after a warning (`acknowledgeAbuse`), which this crate never does by itself.
    Abusive,
    /// The item has no content of its own: a folder, a document, a shortcut.
    NotAFile,
    /// The account may see the file but not download it.
    NotAllowed,
    /// Too many have fetched the file lately (`downloadQuotaExceeded`). The one refusal that ends
    /// by itself: try again hours later.
    QuotaExceeded,
    /// Google gives neither an MD5 nor a revision for it, so nothing would show that what comes is
    /// one version of the file.
    NotDescribed,
}

/// Why a download did not finish. Whether the partial may be continued is
/// [`Partial::can_continue`]'s to say.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum DownloadError {
    /// The caller cancelled.
    #[error("the download was cancelled")]
    Cancelled,
    /// The file has other content now. Start again with `current`.
    #[error("the file changed on the server")]
    Changed {
        /// The version that is there now.
        current: Box<FileVersion>,
    },
    /// The item is gone, with the proof [`MyDrive::item`] asks for.
    #[error("the file is no longer in the drive")]
    Gone,
    /// The item still exists and is no longer in My Drive: not a deletion.
    #[error("the file is no longer in My Drive")]
    Outside,
    /// Google does not give the content.
    #[error("the provider refused to give the file's content")]
    Refused {
        /// Why.
        refusal: Refusal,
        /// Google's answer, when it sent one.
        details: Option<Box<ProviderDetails>>,
    },
    /// The file did not change, and what Google sent for it in one piece is not what Google says
    /// it is. The bytes are not the file: report it, and try again when the item changes.
    #[error("the content the provider sent does not match its own description of the file")]
    ContentDiffers,
    /// What is written is not the start of this version, was cut off in a write, or belongs to a
    /// finished download. Start again from nothing, at most [`MAX_RESTARTS`] times.
    #[error("the partial file cannot be continued")]
    PartialUnusable,
    /// The connection kept breaking or stalling, or bytes came so slowly that the download would
    /// not end.
    #[error("the download kept being interrupted")]
    Interrupted,
    /// The writer failed (a full disk, for example).
    #[error("the downloaded bytes could not be written")]
    Write(#[source] io::Error),
    /// Any error of a call to Google.
    #[error(transparent)]
    Provider(#[from] Error),
}

impl DownloadError {
    /// Whether the error says nothing against the bytes written so far.
    fn spares_partial(&self) -> bool {
        matches!(
            self,
            Self::Cancelled | Self::Interrupted | Self::Refused { .. } | Self::Provider(_)
        )
    }
}

impl MyDrive {
    /// Writes the content of `item` from byte [`Partial::received`] on to `writer`, and checks the
    /// whole of it. `Ok` means that the writer holds exactly `version`, flushed (not synced to
    /// the disk).
    ///
    /// Broken connections, answers cut short, throttling and server errors are met here, going on
    /// from the last byte written. `progress` is called after every piece, on this task: it must
    /// be quick. The download stops when `cancel` completes ([`std::future::pending`] for never),
    /// though not in the middle of a write.
    ///
    /// At most [`MAX_CONCURRENT_DOWNLOADS`](crate::MAX_CONCURRENT_DOWNLOADS) run at a time for one
    /// account. The memory it takes does not depend on the file's size.
    ///
    /// # Errors
    ///
    /// [`DownloadError`]; [`Partial::can_continue`] says what to do with the partial file.
    pub async fn download<W>(
        &self,
        item: &ItemId,
        version: &FileVersion,
        partial: &mut Partial,
        writer: &mut W,
        progress: impl FnMut(Progress) + Send,
        cancel: impl Future<Output = ()> + Send,
    ) -> Result<Downloaded, DownloadError>
    where
        W: AsyncWrite + Unpin + Send + ?Sized,
    {
        if !partial.can_continue() {
            return Err(DownloadError::PartialUnusable);
        }
        let mut cancel = pin!(cancel);
        // The semaphore is never closed; were it, the download would go without a permit.
        let _permit = or_cancel(cancel.as_mut(), self.drive.inner.downloads.acquire())
            .await?
            .ok();
        let mut transfer = Transfer::new(self, item, version, partial, writer, progress, cancel);
        let mut result = transfer.run().await;
        // A buffering writer (`tokio::fs::File`) reports a failed write only now, and the partial
        // must not count bytes that never arrived.
        if (result.is_ok() || transfer.is_good())
            && let Err(error) = transfer.flush().await
        {
            tracing::debug!(%error, "a download's last bytes could not be written");
            if result.is_ok() {
                result = Err(error);
            }
        }
        match &result {
            Ok(_) => {
                partial.state = State::Finished;
                tracing::debug!(item = item.as_str(), "downloaded a file");
            }
            Err(error) => {
                if !error.spares_partial() {
                    partial.state = State::Damaged;
                }
                tracing::debug!(
                    item = item.as_str(),
                    received = partial.received(),
                    %error,
                    "a download stopped"
                );
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(size: u64, hash: Option<&[u8]>, revision: Option<&str>) -> FileVersion {
        FileVersion {
            size: Some(size),
            hash: hash.map_or(FileHash::Missing, |of| FileHash::Known(Md5Hash::of(of))),
            revision: revision.map(|id| RevisionId::new(id).unwrap()),
        }
    }

    #[test]
    fn the_hash_decides_before_the_revision() {
        let same = |a: &FileVersion, b: &FileVersion| {
            assert_eq!(a.same_content(b), b.same_content(a));
            a.same_content(b)
        };
        let a = version(1, Some(b"a"), Some("R1"));
        assert!(same(&a, &version(1, Some(b"a"), Some("R2"))));
        assert!(!same(&a, &version(1, Some(b"b"), Some("R1"))));
        assert!(!same(&a, &version(2, Some(b"a"), Some("R1"))));
        assert!(same(&a, &version(1, None, Some("R1"))));
        assert!(!same(&a, &version(1, None, Some("R2"))));
        assert!(!same(&version(1, None, None), &version(1, None, None)));
    }
}
