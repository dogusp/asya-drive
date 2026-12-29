//! A temporary file being downloaded into, with everything it is owed.

use std::fmt;
use std::fs::File;
use std::io::{self, Seek as _, SeekFrom};

use tokio::io::{AsyncSeekExt as _, AsyncWriteExt as _};

use super::{DownloadError, Downloaded, FileVersion, Partial, Progress};
use crate::hash::Md5Hasher;
use crate::ids::ItemId;
use crate::my_drive::MyDrive;

/// A temporary file and what is known of its content, kept together so that the two cannot
/// disagree. It takes any [`File`] open for reading and writing; making the file, recording,
/// syncing, naming and removing it stay the caller's.
pub struct PartialFile {
    file: tokio::fs::File,
    partial: Partial,
}

impl PartialFile {
    /// Takes `file` as it is: what it holds is read back, whatever its cursor was, and the
    /// download goes on behind it. It is checked with the rest at the end.
    ///
    /// # Errors
    ///
    /// The file's, when it cannot be read.
    pub async fn open(mut file: File) -> io::Result<Self> {
        let read = tokio::task::spawn_blocking(move || {
            file.seek(SeekFrom::Start(0))?;
            let mut hasher = Md5Hasher::new();
            let read = hasher.update_from_reader(&file)?;
            // Where the reading ended, also when something else was appended meanwhile.
            file.seek(SeekFrom::Start(read))?;
            Ok::<_, io::Error>((file, hasher))
        });
        let (file, hasher) = read.await.map_err(io::Error::other)??;
        Ok(Self {
            file: tokio::fs::File::from_std(file),
            partial: Partial::from_written(hasher),
        })
    }

    /// How many bytes are written.
    #[must_use]
    pub fn received(&self) -> u64 {
        self.partial.received()
    }

    /// Whether the next [`download`](Self::download) goes on from what is written. When not, it
    /// starts again from nothing: for the caller that counts
    /// [`MAX_RESTARTS`](super::MAX_RESTARTS).
    #[must_use]
    pub fn can_continue(&self) -> bool {
        self.partial.can_continue()
    }

    /// Fetches `version` of `item` into the file, as [`MyDrive::download`]: from where the last
    /// call ended, or from nothing, the file emptied first, when what is written cannot be
    /// continued.
    ///
    /// # Errors
    ///
    /// [`DownloadError`]. Every one of them allows calling again; whether that makes sense is
    /// the error's to say.
    pub async fn download(
        &mut self,
        drive: &MyDrive,
        item: &ItemId,
        version: &FileVersion,
        progress: impl FnMut(Progress) + Send,
        cancel: impl Future<Output = ()> + Send,
    ) -> Result<Downloaded, DownloadError> {
        if !self.partial.can_continue() {
            self.empty().await.map_err(DownloadError::Write)?;
        }
        let (partial, file) = (&mut self.partial, &mut self.file);
        let done = drive
            .download(item, version, partial, file, progress, cancel)
            .await?;
        let written = self.file.metadata().await.map_err(DownloadError::Write)?;
        if written.len() != done.size {
            // Someone else wrote to it. The partial is finished, so the next call starts again.
            return Err(DownloadError::Write(io::Error::new(
                io::ErrorKind::InvalidData,
                "the temporary file is not as long as what was written to it",
            )));
        }
        Ok(done)
    }

    /// Empties the file and moves back to its start: without the second the next write would
    /// leave a hole of zeros.
    async fn empty(&mut self) -> io::Result<()> {
        self.file.set_len(0).await?;
        self.file.seek(SeekFrom::Start(0)).await?;
        self.partial = Partial::new();
        Ok(())
    }

    /// The file, once every write to it has ended.
    ///
    /// # Errors
    ///
    /// The file's, when the last write failed.
    pub async fn into_file(mut self) -> io::Result<File> {
        self.file.flush().await?;
        Ok(self.file.into_std().await)
    }
}

impl fmt::Debug for PartialFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PartialFile")
            .field("partial", &self.partial)
            .finish_non_exhaustive()
    }
}
