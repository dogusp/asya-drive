//! Google Drive as the engine takes it, with something that happens on the drive **in the middle** of what the
//! engine does there, as when somebody else saves a file in that very moment. Everything goes to the
//! engine's own [`GoogleDrive`]; nothing is answered here.

use std::{
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex, PoisonError},
};

use asya_drive_engine::{
    CheckIn, Drive, DriveError, FetchError, Fetched, GoogleDrive, Known, Overtaken, Place,
    Recycled, Relocation, Restored, Source, Upload, UploadTo, Wanted, Wrote,
};
use asya_drive_state::{Answer, DeltaItem, ItemId};
use tokio::{io::AsyncWrite, runtime::Handle};

/// The last part of an upload session is this long at most (`PART_UNIT` of `crates/gdrive`).
const LAST_PART: u64 = 256 * 1024;

/// A moment in the engine's work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Moment {
    /// The engine is about to put this item into the drive's trash, and waits until the act is over.
    Trash(ItemId),
    /// The last part of new content for this file is about to go. The engine waits for nobody: right after
    /// this the file is looked at once more, and then the upload ends.
    LastPart(ItemId),
}

type Act = Pin<Box<dyn Future<Output = ()> + Send>>;

/// What is to happen when, each once.
#[derive(Default)]
pub(crate) struct Moments(Mutex<Vec<(Moment, Act)>>);

impl Moments {
    /// The next time it is `moment`, `act`.
    pub(crate) fn at(&self, moment: Moment, act: impl Future<Output = ()> + Send + 'static) {
        let mut waiting = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        waiting.push((moment, Box::pin(act)));
    }

    fn take(&self, moment: &Moment) -> Option<Act> {
        let mut waiting = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let at = waiting.iter().position(|(when, _)| when == moment)?;
        Some(waiting.remove(at).1)
    }
}

/// See the module.
pub(crate) struct Watched {
    drive: GoogleDrive,
    moments: Arc<Moments>,
    runtime: Handle,
}

impl Watched {
    /// To be called in a Tokio runtime.
    pub(crate) fn new(drive: GoogleDrive, moments: Arc<Moments>) -> Self {
        Self {
            drive,
            moments,
            runtime: Handle::current(),
        }
    }
}

/// Every question, those with an answer of their own in the trait too: one left out would be another drive.
impl Drive for Watched {
    type Hash = <GoogleDrive as Drive>::Hash;
    type Partial = <GoogleDrive as Drive>::Partial;

    fn service(&self) -> &'static str {
        self.drive.service()
    }

    fn takes_name(&self, name: &[u8], is_folder: bool, at_top: bool) -> bool {
        self.drive.takes_name(name, is_folder, at_top)
    }

    fn name_key(&self, name: &str) -> String {
        self.drive.name_key(name)
    }

    fn names_repeat(&self) -> bool {
        self.drive.names_repeat()
    }

    fn page_limit(&self) -> Option<usize> {
        self.drive.page_limit()
    }

    fn page_in(&self, content: &[u8]) -> Option<ItemId> {
        self.drive.page_in(content)
    }

    fn fits_page(&self, name: &[u8]) -> bool {
        self.drive.fits_page(name)
    }

    fn trashes_each(&self) -> bool {
        self.drive.trashes_each()
    }

    fn is_library(&self) -> bool {
        self.drive.is_library()
    }

    async fn reach(&self) -> Result<(), DriveError> {
        self.drive.reach().await
    }

    async fn is_checked_out(&self, item: &ItemId) -> Result<Option<bool>, DriveError> {
        self.drive.is_checked_out(item).await
    }

    async fn check_in(&self, item: &ItemId) -> Result<CheckIn, DriveError> {
        self.drive.check_in(item).await
    }

    fn hides_lost_access(&self) -> bool {
        self.drive.hides_lost_access()
    }

    fn can_overtake(&self) -> bool {
        self.drive.can_overtake()
    }

    async fn ask(&self, item: &ItemId) -> Result<Answer, DriveError> {
        self.drive.ask(item).await
    }

    async fn fetch<W>(
        &self,
        file: &Wanted,
        partial: &mut Self::Partial,
        writer: &mut W,
        progress: impl FnMut(u64) + Send,
        cancel: impl Future<Output = ()> + Send,
    ) -> Result<Fetched, FetchError>
    where
        W: AsyncWrite + Unpin + Send,
    {
        Box::pin(self.drive.fetch(file, partial, writer, progress, cancel)).await
    }

    async fn children(&self, folder: &ItemId) -> Result<Option<Vec<DeltaItem>>, DriveError> {
        self.drive.children(folder).await
    }

    async fn new_id(&self) -> Result<Option<ItemId>, DriveError> {
        self.drive.new_id().await
    }

    async fn create_folder(&self, to: &Place, id: Option<&ItemId>) -> Result<Wrote, DriveError> {
        Box::pin(self.drive.create_folder(to, id)).await
    }

    async fn relocate(&self, item: &Known, to: &Relocation) -> Result<Wrote, DriveError> {
        Box::pin(self.drive.relocate(item, to)).await
    }

    async fn recycle(
        &self,
        item: &Known,
        contents: &[Known],
        in_trash: &[ItemId],
    ) -> Result<Recycled, DriveError> {
        if let Some(act) = self.moments.take(&Moment::Trash(item.id.clone())) {
            act.await;
        }
        Box::pin(self.drive.recycle(item, contents, in_trash)).await
    }

    async fn look_in_trash(
        &self,
        item: &Known,
        in_trash: &[ItemId],
    ) -> Result<Option<Recycled>, DriveError> {
        Box::pin(self.drive.look_in_trash(item, in_trash)).await
    }

    async fn restore(&self, item: &ItemId) -> Result<Restored, DriveError> {
        Box::pin(self.drive.restore(item)).await
    }

    async fn overtaken(
        &self,
        file: &ItemId,
        known: &str,
        ours: &str,
    ) -> Result<Overtaken, DriveError> {
        self.drive.overtaken(file, known, ours).await
    }

    async fn upload<S: Source>(
        &self,
        upload: &Upload,
        session: Option<&str>,
        source: &Arc<S>,
        keep: &(dyn Fn(Option<&str>) + Send + Sync),
        sent: &(dyn Fn(u64) + Send + Sync),
    ) -> Result<Wrote, DriveError> {
        let last_part = match &upload.to {
            UploadTo::Replace(file) => Some(Moment::LastPart(file.id.clone())),
            UploadTo::New { .. } => None,
        };
        // It is told how much is there before each part goes.
        let watched = |so_far: u64| {
            sent(so_far);
            if upload.size.saturating_sub(so_far) <= LAST_PART
                && let Some(moment) = &last_part
                && let Some(act) = self.moments.take(moment)
            {
                self.runtime.spawn(act);
            }
        };
        Box::pin(self.drive.upload(upload, session, source, keep, &watched)).await
    }
}

/// This needs no account and runs with every `cargo test`.
mod tests {
    use super::*;

    #[tokio::test]
    async fn an_act_is_taken_once_and_only_at_its_moment() {
        let id = |id: &str| ItemId::new(id).unwrap();
        let moments = Moments::default();
        let (sender, mut receiver) = tokio::sync::oneshot::channel();
        moments.at(Moment::Trash(id("a")), async move {
            let _ = sender.send(());
        });
        for other in [Moment::LastPart(id("a")), Moment::Trash(id("b"))] {
            assert!(moments.take(&other).is_none());
        }
        let act = moments.take(&Moment::Trash(id("a"))).unwrap();
        assert!(receiver.try_recv().is_err(), "it began by itself");
        act.await;
        assert_eq!(receiver.try_recv(), Ok(()));
        assert!(moments.take(&Moment::Trash(id("a"))).is_none());
    }
}
