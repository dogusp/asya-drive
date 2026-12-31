//! The content of online-only files for programs that open them (ARCHITECTURE §7), and what is known of each file
//! without a look at the disk.
//!
//! One [`Supply`] belongs to one sync folder. It is made before the engine, for whoever shows the folder, and the
//! engine is given it with [`Settings::on_demand`](crate::Settings::on_demand). While no engine runs, and no
//! [`Serving`](crate::Serving) in its place, it knows no mark and fetches nothing: programs get an error, and every
//! file stays as it is.
//!
//! [`knows`](Supply::knows) and [`state`](Supply::state) answer from memory alone. What they answer from is brought up
//! to date with every write to the base and after every plan.

use std::{
    collections::{HashMap, HashSet},
    io,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{
        Arc, Condvar, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        mpsc,
    },
    task::{Context, Poll},
    time::{Duration, Instant},
};

use asya_drive_local::{Identity, Timestamp};
use asya_drive_state::{
    BaseContent, DriveKey, ItemId, ItemState, LocalState, RootKey, Store, Timestamp as KeptTime,
    Wish,
};
use asya_drive_sync::Existence;
use tokio::{
    io::AsyncWrite,
    runtime::Handle,
    sync::{Semaphore, oneshot, watch},
};

use crate::{
    convert,
    database::Database,
    drive::{ContentHash, Drive, FetchError, PartialDownload as _, Wanted},
    engine::Message,
    opened::{NotOpened, Tell, TellNoRoom, TellStillKept},
    system::{NoContent, OnlineMark, Shows, Sink},
};

/// How many files are fetched for programs at a time; the others wait for their turn.
const PROGRAMS_AT_A_TIME: usize = 4;
/// How often one content is gone on with, or begun again, after the connection broke.
const MAX_RESTARTS: u32 = 3;
/// How long the engine waits for a content that is here to be written down.
const RECORDED_WITHIN: Duration = Duration::from_secs(10);
/// How long whoever opens a file waits for its item to come out of the drive's trash. Mostly that takes a few seconds; and
/// Windows gives up a minute after it asked.
const BACK_WITHIN: Duration = Duration::from_secs(20);
/// How often it is looked whether the item is back.
const LOOKS_EVERY: Duration = Duration::from_millis(200);

/// What is called with whether a file is known ([`Supply::when_known`]).
pub type WhenKnown = Box<dyn FnOnce(bool) + Send>;

/// Whether somebody still waits for that answer.
pub type IsWanted = Box<dyn Fn() -> bool + Send + Sync>;

/// What tells a file from every other in its sync folder, also from a later one with the same number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileKey {
    /// Its number on its disk.
    pub inode: u64,
    /// When it was made, where the file system says so.
    pub born: Option<Timestamp>,
}

impl From<Identity> for FileKey {
    fn from(identity: Identity) -> Self {
        Self {
            inode: identity.inode,
            born: identity.birth,
        }
    }
}

fn key_of(local: &LocalState) -> FileKey {
    let birth = local.identity.birth;
    FileKey {
        inode: local.identity.inode,
        born: birth.and_then(|birth| Timestamp::new(birth.sec, birth.nsec)),
    }
}

/// A content somebody waits for.
#[derive(Debug, Clone)]
pub struct Needed {
    /// The file that stands for it.
    pub file: FileKey,
    /// What the file stands for.
    pub shows: Shows,
}

/// Where the content of a file is, or of everything in a folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Where {
    /// Only on the drive.
    Online,
    /// Some of it is here. Folders only.
    Partly,
    /// On this computer.
    Here,
    /// It is coming, or waits for its turn.
    Downloading,
    /// It is in the folder and does not sync.
    NotSynced,
}

/// Whether something is always kept on this computer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kept {
    /// It is not.
    No,
    /// The user chose it.
    Chosen,
    /// The user chose it for a folder above.
    ByFolder,
}

/// What is known of a file or a folder, for the file managers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Standing {
    /// Where it is.
    pub place: Where,
    /// Whether it is always kept.
    pub kept: Kept,
}

/// What the last plan said: every folder, and the files that are not simply here.
#[derive(Debug, Default)]
pub(crate) struct Standings {
    pub(crate) folders: HashMap<PathBuf, Standing>,
    pub(crate) files: HashMap<PathBuf, Standing>,
}

/// Why a content did not come, in full.
#[derive(Debug)]
pub(crate) enum Trouble {
    Drive(FetchError),
    Here(NoContent),
    /// The drive gives the file with this many bytes, and says it has another size (ARCHITECTURE §5, "Files served
    /// otherwise than described").
    OtherSize(u64),
    /// It is not on the drive any more.
    Gone,
}

impl Trouble {
    fn why(&self) -> NoContent {
        use crate::drive::DriveError;

        match self {
            Self::Here(why) => *why,
            Self::Gone => NoContent::Changed,
            Self::OtherSize(_) => NoContent::NotTheFile,
            Self::Drive(error) => match error {
                FetchError::Drive(DriveError::Offline | DriveError::Throttled(_))
                | FetchError::Interrupted => NoContent::Offline,
                FetchError::Drive(DriveError::SignInAgain | DriveError::Closed(_))
                | FetchError::Refused
                | FetchError::Malware
                | FetchError::NotOffered => NoContent::NotAllowed,
                FetchError::Changed => NoContent::Changed,
                FetchError::Differs { .. } => NoContent::NotTheFile,
                FetchError::Cancelled => NoContent::Stopped,
                FetchError::Write => NoContent::Disk,
                _ => NoContent::Failed,
            },
        }
    }
}

/// A cut that was announced, and what the base said before.
struct Cut {
    id: ItemId,
    before: BaseContent,
    after: BaseContent,
}

/// What an engine gives while it runs.
pub(crate) trait Source: Send + Sync {
    fn database(&self) -> &Database;
    fn root(&self) -> RootKey;
    fn runtime(&self) -> &Handle;
    /// Asks the engine for another look, and for what is new on the drive when what it lists `is_stale`.
    /// `false` when no engine runs that could look.
    fn look(&self, is_stale: bool) -> bool;
    /// Whether the item `id` is in the drive's trash because Asya Drive put it there for a deletion here. **This blocks**, on
    /// the disk.
    fn is_ours_in_trash(&self, id: &str) -> bool;
    /// Brings `needed` into `sink`. **This blocks.** The hash of what came.
    fn bring(
        &self,
        needed: &Needed,
        sink: &mut dyn Sink,
        received: &Arc<AtomicU64>,
    ) -> Result<String, Trouble>;
}

/// Brings the content of the online-only files of one sync folder.
#[derive(Default)]
pub struct Supply {
    source: Mutex<Option<Arc<dyn Source>>>,
    /// The online-only files the base has: by item, which file and which version.
    known: Mutex<HashMap<String, (FileKey, String)>>,
    /// Items in the drive's trash that do not come out of it for now, though a file here stands for them: the drive or the
    /// user's settings say so. Nobody waits for them.
    stay_gone: Mutex<HashSet<String>>,
    /// The last cycle ended because the drive gave no answer: nothing comes out of its trash before it does again.
    is_cut_off: AtomicBool,
    standings: Mutex<Arc<Standings>>,
    cuts: Mutex<HashMap<FileKey, Cut>>,
    /// What the engine itself asked for, by item: it waits for its turn there. The number is the last request's.
    ours: Mutex<HashMap<String, u64>>,
    /// How many of these there were.
    requests: AtomicU64,
    /// Why the last of these did not come, with the request's number.
    troubles: Mutex<HashMap<String, (u64, Trouble)>>,
    /// Why the last fetch of these did not come, in full, for the user: until whoever shows the folder says that a program
    /// waited for it.
    pub(crate) reasons: Mutex<HashMap<String, NotOpened>>,
    /// Nothing is fetched for now.
    pub(crate) refuses: AtomicBool,
    /// Who is told of the files that programs opened.
    pub(crate) tell: Mutex<Option<Tell>>,
    /// Who is told of what the user wants kept and the disk has no room for.
    pub(crate) no_room: Mutex<Option<TellNoRoom>>,
    /// Who is told of what stays always kept though the user said otherwise.
    pub(crate) still_kept: Mutex<Option<TellStillKept>>,
    /// Of what the drive gives with another size than it says: the version, and that size.
    served: Mutex<HashMap<String, (String, u64)>>,
    /// How much has come of each item that is being fetched.
    under_way: Mutex<HashMap<String, Arc<AtomicU64>>>,
    /// Told when one of them ends.
    ended: Condvar,
    /// How many programs wait for a content.
    waiting: AtomicUsize,
    turns: Turns,
    /// Everything runs where it is asked for: for tests that count steps.
    #[cfg(test)]
    pub(crate) one_by_one: std::sync::atomic::AtomicBool,
}

struct Turns(Arc<Semaphore>);

impl Default for Turns {
    fn default() -> Self {
        Self(Arc::new(Semaphore::new(PROGRAMS_AT_A_TIME)))
    }
}

impl std::fmt::Debug for Supply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Supply")
            .field("waiting", &self.waiting)
            .finish_non_exhaustive()
    }
}

pub(crate) fn held<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    // Nothing in here is left half changed by a panic.
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One program that waits, as long as this lives.
struct Waits(Arc<Supply>);

impl Waits {
    fn new(supply: &Arc<Supply>) -> Self {
        supply.waiting.fetch_add(1, Ordering::Relaxed);
        Self(Arc::clone(supply))
    }
}

impl Drop for Waits {
    fn drop(&mut self) {
        self.0.waiting.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Supply {
    /// One that knows nothing yet.
    #[must_use]
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Whether the base has this very file, with this very mark, as online only. Asked before anything of a marked file
    /// is changed (§7, rule 17). It waits for no disk and no network.
    #[must_use]
    pub fn knows(&self, file: FileKey, mark: &OnlineMark) -> bool {
        let known = held(&self.known);
        known
            .get(mark.id.as_str())
            .is_some_and(|(whose, version)| *whose == file && version == mark.version.as_str())
    }

    /// Calls `then` with what [`knows`](Self::knows) says of the file: at once, but for a file that came back here while its
    /// item is still in the drive's trash, where Asya Drive had put it. The engine takes that out again, so the answer waits
    /// until it has, for at most [`BACK_WITHIN`] and as long as it `is_wanted`. An item that is gone for good, that somebody
    /// else deleted, or that the drive does not give back is not waited for, and none while the drive cannot be reached.
    ///
    /// It waits on no thread of the caller's and takes no turn of a download. `then` may be dropped uncalled when the
    /// program ends.
    pub fn when_known(
        self: &Arc<Self>,
        file: FileKey,
        mark: &OnlineMark,
        is_wanted: IsWanted,
        then: WhenKnown,
    ) {
        let is_known = self.knows(file, mark);
        #[cfg(test)]
        if self.one_by_one.load(Ordering::Relaxed) {
            return then(is_known);
        }
        let source = self.source();
        let (false, Some(source)) = (is_known, source) else {
            return then(is_known);
        };
        let (supply, mark) = (Arc::clone(self), mark.clone());
        let runtime = source.runtime().clone();
        runtime.spawn(async move {
            supply
                .until_back(&source, mark.id.as_str(), &*is_wanted)
                .await;
            let is_known = supply.knows(file, &mark);
            // What follows looks at the disk.
            let work = tokio::task::spawn_blocking(move || then(is_known));
            if let Err(error) = work.await {
                tracing::error!(%error, "what waited for a file that came back ended by a fault");
            }
        });
    }

    /// Waits while the item `id` is on its way out of the drive's trash, for at most [`BACK_WITHIN`] and as long as it
    /// `is_wanted`.
    async fn until_back(
        &self,
        source: &Arc<dyn Source>,
        id: &str,
        is_wanted: &(dyn Fn() -> bool + Send + Sync),
    ) {
        let until = Instant::now() + BACK_WITHIN;
        let mut is_asked = false;
        loop {
            if Instant::now() >= until || !is_wanted() {
                return;
            }
            if !self.is_coming_back(source, id).await {
                return;
            }
            // The engine may not have looked at the folder since. While none runs nobody takes the item out.
            if !is_asked && !source.look(false) {
                return;
            }
            is_asked = true;
            tokio::time::sleep(LOOKS_EVERY).await;
        }
    }

    /// Whether the item `id` is on its way out of the drive's trash: Asya Drive put it there, and nothing says that it stays.
    async fn is_coming_back(&self, source: &Arc<dyn Source>, id: &str) -> bool {
        let is_cut_off = self.is_cut_off.load(Ordering::Relaxed);
        if is_cut_off || !self.is_still(source) || held(&self.stay_gone).contains(id) {
            return false;
        }
        let (source, id) = (Arc::clone(source), id.to_owned());
        let asked = tokio::task::spawn_blocking(move || source.is_ours_in_trash(&id));
        asked.await.unwrap_or(false)
    }

    /// Whether the drive gives no answers now.
    pub(crate) fn nothing_comes_back(&self, is_so: bool) {
        self.is_cut_off.store(is_so, Ordering::Relaxed);
    }

    /// The item `id` stays in the drive's trash for now, or with `stays` false is asked for again.
    pub(crate) fn stays_gone(&self, id: &str, stays: bool) {
        let mut stay_gone = held(&self.stay_gone);
        if stays {
            stay_gone.insert(id.to_owned());
        } else {
            stay_gone.remove(id);
        }
    }

    /// The file that stands for this version of this item, for a system that names only these two when it asks for a
    /// content. It waits for no disk and no network.
    #[must_use]
    pub fn file_of(&self, mark: &OnlineMark) -> Option<FileKey> {
        let known = held(&self.known);
        let (file, version) = known.get(mark.id.as_str())?;
        (version == mark.version.as_str()).then_some(*file)
    }

    /// A program is about to cut this online-only file to nothing, which takes its mark away. That is written into the
    /// base first: a plan made before must not bring the drive's content back (§7, rule 15). **This blocks**, on the disk.
    ///
    /// # Errors
    ///
    /// [`NoContent`]: the file must not be cut then.
    pub fn cutting(&self, file: FileKey, mark: &OnlineMark) -> Result<(), NoContent> {
        let source = self.source().ok_or(NoContent::Failed)?;
        crate::step("write down that a file is cut").map_err(|_| NoContent::Disk)?;
        let id = ItemId::new(mark.id.as_str()).map_err(|_| NoContent::Changed)?;
        let trouble = |error: asya_drive_state::Error| {
            tracing::warn!(%error, "a file cannot be cut: that cannot be written down");
            NoContent::Disk
        };
        let mut store = source.database().store();
        if !self.is_still(&source) {
            return Err(NoContent::Failed);
        }
        let known = store.base_item(source.root(), &id).map_err(trouble)?;
        let known = known
            .filter(|known| {
                known.online.as_deref() == Some(mark.version.as_str())
                    && key_of(&known.local) == file
            })
            .ok_or(NoContent::Changed)?;
        let before = known.content();
        let never = asya_drive_sync::Timestamp::NEVER;
        let cut = BaseContent {
            local: LocalState {
                identity: before.local.identity,
                // What the program leaves is another content than this, whatever its size and time are.
                size: known.size.unwrap_or(before.local.size),
                mtime: KeptTime {
                    sec: never.sec,
                    nsec: never.nsec,
                },
            },
            local_hash: None,
            online: None,
        };
        let is_written = store
            .record_content_if(source.root(), &id, &before, || true, &cut)
            .map_err(trouble)?;
        if !is_written {
            return Err(NoContent::Changed);
        }
        self.learn(&store, source.root(), [&id]);
        drop(store);
        held(&self.cuts).insert(
            file,
            Cut {
                id,
                before,
                after: cut,
            },
        );
        Ok(())
    }

    /// What [`cutting`](Self::cutting) announced was done, or with `is_done` false was not. **This blocks**, on the disk.
    pub fn was_cut(&self, file: FileKey, is_done: bool) {
        let (Some(cut), Some(source)) = (held(&self.cuts).remove(&file), self.source()) else {
            return;
        };
        let mut store = source.database().store();
        if !self.is_still(&source) {
            // The next engine finds the mark, or that there is none.
            return;
        }
        let root = source.root();
        let written = if is_done {
            // Once more: whatever was recorded of the file since was of before the cut.
            match store.base_item(root, &cut.id) {
                Ok(Some(now)) if now.online.is_some() && key_of(&now.local) == file => {
                    store.record_content_if(root, &cut.id, &now.content(), || true, &cut.after)
                }
                Ok(_) => Ok(true),
                Err(error) => Err(error),
            }
        } else {
            store.record_content_if(root, &cut.id, &cut.after, || true, &cut.before)
        };
        if let Err(error) = written {
            // Before the cut it was written down already; after one that failed the mark says what is right.
            tracing::warn!(%error, "what became of a cut file cannot be written down");
        }
        self.learn(&store, root, [&cut.id]);
        drop(store);
        source.look(false);
    }

    /// Brings the content `needed` into `sink`, checks it, and records it once the file has it. It returns at once. A
    /// content of no bytes needs no drive.
    pub fn fetch(self: &Arc<Self>, needed: Needed, sink: Box<dyn Sink>) {
        let Some(source) = self.source() else {
            return sink.fail(NoContent::Failed);
        };
        let ours = held(&self.ours).get(needed.shows.mark.id.as_str()).copied();
        let supply = Arc::clone(self);
        #[cfg(test)]
        if self.one_by_one.load(Ordering::Relaxed) {
            supply.fill(&source, &needed, sink, ours);
            return;
        }
        let runtime = source.runtime().clone();
        runtime.spawn(async move {
            // The base may still have a file whose item is on its way out of the drive's trash. Before the turn, which others
            // can use meanwhile; and the engine, which lets programs that wait go first, has to go on for it.
            if ours.is_none() {
                let id = needed.shows.mark.id.as_str();
                // Whoever gives it up in this rare time is seen when the content's turn has come.
                supply.until_back(&source, id, &|| true).await;
            }
            // What the engine asked for has had its turn in the plan.
            let _waits = ours.is_none().then(|| Waits::new(&supply));
            let _turn = if ours.is_some() {
                None
            } else {
                Arc::clone(&supply.turns.0).acquire_owned().await.ok()
            };
            let work =
                tokio::task::spawn_blocking(move || supply.fill(&source, &needed, sink, ours));
            if let Err(error) = work.await {
                tracing::error!(%error, "a fetch ended by a fault");
            }
        });
    }

    /// What is known of the file or folder `path` (from the sync folder on, empty for itself); `None` when nothing is.
    /// It waits for no disk and no network.
    #[must_use]
    pub fn state(&self, path: &Path) -> Option<Standing> {
        let standings = Arc::clone(&held(&self.standings));
        let known = standings.folders.get(path);
        if let Some(known) = known.or_else(|| standings.files.get(path)) {
            return Some(*known);
        }
        let folder = standings.folders.get(path.parent()?)?;
        Some(Standing {
            place: Where::Here,
            kept: match folder.kept {
                Kept::No => Kept::No,
                Kept::Chosen | Kept::ByFolder => Kept::ByFolder,
            },
        })
    }

    /// How many programs wait for a content.
    #[must_use]
    pub fn waiting(&self) -> usize {
        self.waiting.load(Ordering::Relaxed)
    }

    pub(crate) fn source(&self) -> Option<Arc<dyn Source>> {
        held(&self.source).clone()
    }

    /// Whether the engine that `source` is of still runs. While its store is in hand that stays so.
    fn is_still(&self, source: &Arc<dyn Source>) -> bool {
        self.source().is_some_and(|now| Arc::ptr_eq(&now, source))
    }

    /// Fetches and records; it is on the thread for it. `ours` is the number of the engine's request, if it is one.
    fn fill(
        &self,
        source: &Arc<dyn Source>,
        needed: &Needed,
        mut sink: Box<dyn Sink>,
        ours: Option<u64>,
    ) {
        let id = needed.shows.mark.id.as_str();
        let received = Arc::new(AtomicU64::new(0));
        held(&self.reasons).remove(id);
        held(&self.under_way).insert(id.to_owned(), Arc::clone(&received));
        let came = if sink.is_stopped() || self.refuses.load(Ordering::SeqCst) {
            Err(Trouble::Here(NoContent::Stopped))
        } else {
            source.bring(needed, &mut *sink, &received)
        };
        let is_stale = matches!(came, Err(Trouble::Drive(FetchError::Changed)));
        // Whoever waits is told last: by then everything about it is known.
        let trouble = match came {
            Ok(hash) => match sink.done() {
                Ok(()) => {
                    self.came(source, needed, hash);
                    None
                }
                Err(why) => Some(Trouble::Here(why)),
            },
            Err(trouble) => {
                let trouble = match trouble {
                    Trouble::OtherSize(size) => {
                        self.is_served_as(source, needed, size, ours.is_some())
                    }
                    trouble => trouble,
                };
                let why = trouble.why();
                // Before the program is told, and with that the user.
                match &trouble {
                    // Whoever stopped it knows that, and it is said without this.
                    Trouble::Drive(FetchError::Cancelled) if sink.is_stopped() => {}
                    // The engine ended under it.
                    Trouble::Drive(FetchError::Cancelled) => {
                        held(&self.reasons).insert(id.to_owned(), NotOpened::NotServed);
                    }
                    trouble => {
                        held(&self.reasons).insert(id.to_owned(), trouble.into());
                    }
                }
                tracing::info!(?trouble, "an online-only file was not fetched");
                self.keep_why(id, ours, trouble);
                sink.fail(why);
                None
            }
        };
        if let Some(trouble) = trouble {
            self.keep_why(id, ours, trouble);
        }
        // A fetch that was given up may end after a newer one of the same item began, of which these are then.
        if let Some(request) = ours {
            self.is_over(id, request);
        }
        {
            let mut under_way = held(&self.under_way);
            if (under_way.get(id)).is_some_and(|now| Arc::ptr_eq(now, &received)) {
                under_way.remove(id);
            }
        }
        self.ended.notify_all();
        if ours.is_none() {
            source.look(is_stale);
        }
    }

    /// Keeps why the engine's request did not bring `id`, unless it was given up for a newer one.
    fn keep_why(&self, id: &str, ours: Option<u64>, trouble: Trouble) {
        let Some(request) = ours else { return };
        let is_last = held(&self.ours).get(id) == Some(&request);
        if is_last {
            held(&self.troubles).insert(id.to_owned(), (request, trouble));
        }
    }

    /// The engine waits for this request no more. A newer one stays.
    fn is_over(&self, id: &str, request: u64) {
        let mut ours = held(&self.ours);
        if ours.get(id) == Some(&request) {
            ours.remove(id);
        }
    }

    /// The drive gives what is `needed` with `size` bytes, which its mark does not say. The engine is to fetch it, with a mark
    /// that does: whoever opened it wants it here, and gets an error this once.
    fn is_served_as(
        &self,
        source: &Arc<dyn Source>,
        needed: &Needed,
        size: u64,
        is_ours: bool,
    ) -> Trouble {
        let mark = &needed.shows.mark;
        let told = (mark.version.as_str().to_owned(), size);
        let before = held(&self.served).insert(mark.id.as_str().to_owned(), told.clone());
        if before.is_some_and(|before| before.0 == told.0 && before != told) {
            // Another size each time is no file at all.
            return Trouble::Drive(FetchError::Differs { try_later: true });
        }
        if is_ours {
            return Trouble::Here(NoContent::Changed);
        }
        if let Ok(id) = ItemId::new(mark.id.as_str()) {
            let mut store = source.database().store();
            if self.is_still(source)
                && let Err(error) = store.wish(source.root(), &[id], Wish::Fetch)
            {
                tracing::warn!(%error, "a file of another size is not fetched");
            }
        }
        Trouble::Here(NoContent::NotTheFile)
    }

    /// How many bytes the drive gives for this version, when it is known to say something else.
    pub(crate) fn served_size(&self, mark: &OnlineMark) -> Option<u64> {
        let served = held(&self.served);
        let (version, size) = served.get(mark.id.as_str())?;
        (version == mark.version.as_str()).then_some(*size)
    }

    /// Writes into the base that the content is here. When that fails, or the base says something else by now, the next
    /// look finds a file without a mark and compares it.
    fn came(&self, source: &Arc<dyn Source>, needed: &Needed, hash: String) {
        let Ok(id) = ItemId::new(needed.shows.mark.id.as_str()) else {
            return;
        };
        if let Err(error) = crate::step("record a content that came") {
            tracing::warn!(error, "a file that came is not written down yet");
            return;
        }
        let root = source.root();
        let mut store = source.database().store();
        if !self.is_still(source) {
            return;
        }
        let known = match store.base_item(root, &id) {
            Ok(known) => known,
            Err(error) => {
                tracing::warn!(%error, "a file that came is not written down yet");
                return;
            }
        };
        let Some(known) = known.filter(|known| {
            known.online.as_deref() == Some(needed.shows.mark.version.as_str())
                && key_of(&known.local) == needed.file
        }) else {
            return;
        };
        let before = known.content();
        // Not what is there: a program may have written to it already, and that is an edit.
        let now = BaseContent {
            local: LocalState {
                identity: before.local.identity,
                size: needed.shows.size,
                mtime: KeptTime {
                    sec: needed.shows.modified.sec(),
                    nsec: needed.shows.modified.nsec(),
                },
            },
            local_hash: Some(hash),
            online: None,
        };
        if let Err(error) = store.record_content_if(root, &id, &before, || true, &now) {
            tracing::warn!(%error, "a file that came is not written down yet");
        }
        self.learn(&store, root, [&id]);
    }

    /// Brings what is known of the items `ids` up to date with the base in `store`.
    pub(crate) fn learn<'a>(
        &self,
        store: &Store,
        root: RootKey,
        ids: impl IntoIterator<Item = &'a ItemId>,
    ) {
        for id in ids {
            let item = store.base_item(root, id);
            let mut known = held(&self.known);
            match item {
                Ok(Some(item)) if item.online.is_some() => {
                    let version = item.online.unwrap_or_default();
                    known.insert(id.as_str().to_owned(), (key_of(&item.local), version));
                    // Should it go to the trash again, that is a new story.
                    held(&self.stay_gone).remove(id.as_str());
                }
                Ok(_) => {
                    known.remove(id.as_str());
                }
                Err(error) => {
                    // To know too little costs a program an error; to know too much, a file its content.
                    tracing::warn!(%error, "whether a file is online only is not known");
                    known.remove(id.as_str());
                }
            }
        }
    }

    /// Learns the whole base in `store` anew.
    pub(crate) fn learn_all(
        &self,
        store: &Store,
        root: RootKey,
    ) -> Result<(), asya_drive_state::Error> {
        let items = store.base_items(root)?;
        let items = items.into_iter().filter_map(|item| {
            let version = item.online?;
            Some((item.id.as_str().to_owned(), (key_of(&item.local), version)))
        });
        *held(&self.known) = items.collect();
        Ok(())
    }

    /// From now on `drive` brings the contents, and the base of `key` in `database` is written to.
    pub(crate) fn connect<D: Drive>(
        &self,
        (database, drive): (&Arc<Database>, &Arc<D>),
        key: (DriveKey, RootKey),
        runtime: &Handle,
        sender: &mpsc::Sender<Message>,
        stopping: &watch::Receiver<bool>,
    ) -> Arc<dyn Source> {
        let source: Arc<dyn Source> = Arc::new(Of {
            database: Arc::clone(database),
            drive: Arc::clone(drive),
            key,
            runtime: runtime.clone(),
            sender: sender.clone(),
            stopping: stopping.clone(),
        });
        *held(&self.source) = Some(Arc::clone(&source));
        source
    }

    /// The engine has ended: from when this returns nothing of here writes to its base. Whatever does looks
    /// [once more](Self::is_still) with the store in hand, which this waits for.
    pub(crate) fn disconnect(&self) {
        if let Some(source) = self.source() {
            self.disconnect_from(&source);
        }
    }

    /// The same, if it is still `source` that gives: whoever came after it stays.
    pub(crate) fn disconnect_from(&self, source: &Arc<dyn Source>) {
        let _store = source.database().store();
        if !self.is_still(source) {
            return;
        }
        *held(&self.source) = None;
        held(&self.known).clear();
        held(&self.ours).clear();
        held(&self.stay_gone).clear();
        self.nothing_comes_back(false);
        // Some of what was under way is only told now.
        held(&self.reasons).retain(|_, why| *why == NotOpened::NotServed);
    }

    pub(crate) fn stands(&self, standings: Standings) {
        *held(&self.standings) = Arc::new(standings);
    }

    /// The engine itself is about to ask for the content of `id`: the number of this request.
    pub(crate) fn is_wanted_by_us(&self, id: &str) -> u64 {
        let request = self.requests.fetch_add(1, Ordering::Relaxed);
        held(&self.troubles).remove(id);
        held(&self.ours).insert(id.to_owned(), request);
        request
    }

    /// The engine's `request` for `id` has ended. Why, when it is known better than the system can say.
    pub(crate) fn why_not(&self, id: &str, request: u64) -> Option<Trouble> {
        self.is_over(id, request);
        let mut troubles = held(&self.troubles);
        if troubles.get(id)?.0 != request {
            return None;
        }
        troubles.remove(id).map(|(_, trouble)| trouble)
    }

    /// Waits until the fetch of `id` is recorded, whose file has its content already: a plan made in between would have
    /// to find that out by itself.
    pub(crate) fn until_recorded(&self, id: &str) {
        let under_way = held(&self.under_way);
        let is_open = |under_way: &mut HashMap<String, _>| under_way.contains_key(id);
        drop(
            self.ended
                .wait_timeout_while(under_way, RECORDED_WITHIN, is_open),
        );
    }

    /// How much of `id` has come.
    pub(crate) fn received(&self, id: &str) -> u64 {
        let under_way = held(&self.under_way);
        under_way
            .get(id)
            .map_or(0, |received| received.load(Ordering::Relaxed))
    }
}

/// The parts of a running engine.
struct Of<D> {
    database: Arc<Database>,
    drive: Arc<D>,
    key: (DriveKey, RootKey),
    runtime: Handle,
    sender: mpsc::Sender<Message>,
    stopping: watch::Receiver<bool>,
}

/// The system's end of a download, as the drive writes to it. The thread is the download's own, so writing may
/// block it.
struct Writer<'a, H> {
    sink: &'a mut dyn Sink,
    hasher: &'a mut H,
    /// How many bytes came, of which only the first `limit` have a place.
    came: &'a mut u64,
    limit: u64,
    error: Option<NoContent>,
}

impl<H: ContentHash> AsyncWrite for Writer<'_, H> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
        piece: &[u8],
    ) -> Poll<io::Result<usize>> {
        let end = self.came.saturating_add(piece.len() as u64);
        // What is too much is only counted: then it is known how large the file is.
        let written = if end > self.limit {
            Ok(())
        } else {
            self.sink.write(piece)
        };
        Poll::Ready(match written {
            Ok(()) => {
                *self.came = end;
                self.hasher.update(piece);
                Ok(piece.len())
            }
            Err(why) => {
                self.error = Some(why);
                Err(io::Error::other(why))
            }
        })
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

/// Whether two versions are told by different things, a hash and a tag: that alone makes them no different ones.
fn is_told_otherwise(one: &str, other: &str) -> bool {
    let kind = |version: &str| version.split(':').next().map(str::to_owned);
    kind(one) != kind(other)
}

impl<D: Drive> Of<D> {
    /// The item `needed` is of, if the drive's tree still has that version.
    fn item(&self, needed: &Needed) -> Result<asya_drive_state::RemoteItem, Trouble> {
        let changed = || Trouble::Here(NoContent::Changed);
        let id = ItemId::new(needed.shows.mark.id.as_str()).map_err(|_| changed())?;
        let store = self.database.store();
        let trouble = |error: asya_drive_state::Error| {
            tracing::warn!(%error, "what is to be fetched cannot be looked up");
            Trouble::Here(NoContent::Failed)
        };
        let base = store.base_item(self.key.1, &id).map_err(trouble)?;
        let item = store.tree(self.key.0).item(&id).map_err(trouble)?;
        let (Some(base), Some(item)) = (base, item) else {
            return Err(changed());
        };
        if item.state != ItemState::Present {
            return Err(Trouble::Gone);
        }
        let wanted = needed.shows.mark.version.as_str();
        let now = convert::remote_item(&item, Existence::Present, false).version();
        let is_it = now.as_ref().is_some_and(|now| {
            now.as_str() == wanted
                || is_told_otherwise(now.as_str(), wanted)
                    && !convert::is_other_content(&base, &item)
        });
        if is_it { Ok(item) } else { Err(changed()) }
    }
}

impl<D: Drive> Source for Of<D> {
    fn database(&self) -> &Database {
        &self.database
    }

    fn root(&self) -> RootKey {
        self.key.1
    }

    fn runtime(&self) -> &Handle {
        &self.runtime
    }

    fn look(&self, is_stale: bool) -> bool {
        // The engine may have ended.
        self.sender.send(Message::Supplied(is_stale)).is_ok()
    }

    fn is_ours_in_trash(&self, id: &str) -> bool {
        let Ok(id) = ItemId::new(id) else {
            return false;
        };
        let store = self.database.store();
        let tree = store.tree(self.key.0);
        tree.is_own_trash(&id).unwrap_or_else(|error| {
            tracing::warn!(%error, "whether an item comes out of the trash is not known");
            false
        })
    }

    fn bring(
        &self,
        needed: &Needed,
        sink: &mut dyn Sink,
        received: &Arc<AtomicU64>,
    ) -> Result<String, Trouble> {
        let item = self.item(needed)?;
        if needed.shows.size == 0 {
            return Ok(D::Hash::default().finish());
        }
        let wanted = Wanted {
            file: convert::known(&item),
            held: None,
        };
        let mut stopping = self.stopping.clone();
        let mut tries = 0;
        let mut partial = D::Partial::default();
        // Of everything that was written: what the drive says of it is not taken on trust.
        let mut hasher = D::Hash::default();
        let mut came = 0;
        loop {
            let (stop, stopped) = oneshot::channel::<()>();
            sink.on_stop(Box::new(move || {
                // Nobody listens any more once it is here.
                let _ = stop.send(());
            }));
            sink.started();
            let mut writer = Writer {
                sink: &mut *sink,
                hasher: &mut hasher,
                came: &mut came,
                limit: needed.shows.size,
                error: None,
            };
            let done = self.runtime.block_on(self.drive.fetch(
                &wanted,
                &mut partial,
                &mut writer,
                |bytes| received.store(bytes, Ordering::Relaxed),
                async {
                    let unwanted = async {
                        // The call was thrown away without being made.
                        if stopped.await.is_err() {
                            std::future::pending::<()>().await;
                        }
                    };
                    let ending = async {
                        if stopping.wait_for(|stop| *stop).await.is_err() {
                            std::future::pending::<()>().await;
                        }
                    };
                    tokio::select! {
                        () = unwanted => {}
                        () = ending => {}
                    }
                },
            ));
            if let Some(why) = writer.error {
                return Err(Trouble::Here(why));
            }
            match done {
                Ok(done) => {
                    // The drive's part has compared it with what the drive says of the file, or knows better.
                    let hash = hasher.finish();
                    return if hash != done.hash || done.size != came {
                        Err(Trouble::Drive(FetchError::Differs { try_later: true }))
                    } else if came != needed.shows.size {
                        Err(Trouble::OtherSize(came))
                    } else {
                        Ok(hash)
                    };
                }
                Err(FetchError::Interrupted)
                    if tries < MAX_RESTARTS && !sink.is_stopped() && partial.can_continue() =>
                {
                    tries += 1;
                }
                Err(FetchError::StartAgain | FetchError::Interrupted)
                    if tries < MAX_RESTARTS && !sink.is_stopped() =>
                {
                    tries += 1;
                    received.store(0, Ordering::Relaxed);
                    partial = D::Partial::default();
                    hasher = D::Hash::default();
                    came = 0;
                    sink.restart().map_err(Trouble::Here)?;
                }
                Err(error) => return Err(Trouble::Drive(error)),
            }
        }
    }
}
