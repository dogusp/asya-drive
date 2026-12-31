//! Files on demand on Windows: the sync engine on one side, the Cloud Files API of `asya-drive-cloud-files` on the other
//! (ARCHITECTURE §7). What [`mounted`](crate::mounted) is on Linux.
//!
//! The two crates know nothing of each other. The engine asks a [`Placeholders`] for what a system does in its own way;
//! Windows' questions end at a [`Contents`], which asks what only the database and the drive know. This is both, and
//! [`CloudFiles`] is what the account's host starts and stops.
//!
//! Nothing is moved here: the folder the user knows is the folder with the files.

use std::{
    fs::File,
    io,
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use asya_drive_cloud_files::{
    self as cloud, Connection, Contents, Facts, FetchFailed, Filling, Held, Mark, Marked, Moment,
    NotDone as NotDoneHere, NotHeld as NotHeldHere, NotMade, Purpose, Refused, Root, Seen, Wanted,
};
use asya_drive_engine::{
    Extras, FileKey, HeldFile, HeldFor, Marking, Needed, NoContent, NotDone, NotHeld, OnlineMark,
    Opened as OpenedFile, Pin, Placeholders, RemoteId, Shows, Sink, Supply, Version, WhenFetched,
};
use asya_drive_ipc::{
    BoxFuture,
    types::{FilesUnavailable, WhenOpened, WhenOpenedResult},
};
use asya_drive_local::{
    Error as DiskError, FileState, Name, RelPath, SyncRoot, TempName, Timestamp,
    open_folder_to_show, open_item_to_show,
};
use asya_drive_log::chain;
use asya_drive_portable::join_below;
use tracing::info;

use crate::{
    on_demand::{Fetch, Going, Kept, Means, NotShown, Show, Shown},
    own_folder::{NotOpened, OwnFolder},
};

/// What tells the registration of `folder` from every other: its number on its disk. A folder is of one account alone,
/// and a registration is Windows' knowledge of that very folder, wherever it is moved.
pub(crate) fn root_id(folder: &Path) -> io::Result<String> {
    let folder = open_folder_to_show(folder).map_err(io::Error::other)?;
    Ok(format!("{:016x}", cloud::facts(&folder)?.file))
}

/// What Windows gets: the contents, and what the database knows of each file.
struct FromTheDrive {
    supply: Arc<Supply>,
    /// The folder with the files.
    folder: PathBuf,
}

impl Contents for FromTheDrive {
    fn knows(&self, file: u64, mark: &Mark) -> bool {
        self.supply.knows(key(file), &version_of(mark))
    }

    fn when_known(
        &self,
        file: u64,
        mark: &Mark,
        is_wanted: Box<dyn Fn() -> bool + Send + Sync>,
        then: Box<dyn FnOnce(bool) + Send>,
    ) {
        (self.supply).when_known(key(file), &version_of(mark), is_wanted, then);
    }

    fn fetch(&self, wanted: Wanted, to: Filling) {
        let mark = version_of(&wanted.mark);
        // It was known a moment ago: whoever opens it again finds what is there now.
        let Some(file) = self.supply.file_of(&mark) else {
            return to.fail(FetchFailed::Changed);
        };
        let Some(modified) = timestamp(wanted.mark.modified()) else {
            return to.fail(FetchFailed::Failed);
        };
        let shows = Shows {
            mark,
            size: wanted.mark.size(),
            modified,
        };
        (self.supply).fetch(Needed { file, shows }, Box::new(Opened(to)));
    }

    fn opened(&self, wanted: &Wanted, came: Result<(), FetchFailed>) {
        let path = wanted.path.as_deref();
        // Nobody could be told which file it is, and "a file" would only worry them.
        let Some(path) = path.and_then(|path| below(&self.folder, path)) else {
            return;
        };
        let file = OpenedFile {
            item: Some(wanted.mark.item().to_owned()),
            path,
            program: wanted.program.clone(),
            size: Some(wanted.mark.size()),
        };
        let came = came.map_err(|why| match why {
            // The user reads that it did not answer, which says more than that they are offline: they may not be.
            FetchFailed::Silent => NoContent::Failed,
            why => no_content(why),
        });
        self.supply.opened(file, came);
    }
}

/// Where a content goes: beside the file, until all of it is here and right.
#[derive(Debug)]
struct Opened(Filling);

impl Sink for Opened {
    fn started(&self) {
        self.0.started();
    }

    fn write(&mut self, piece: &[u8]) -> Result<(), NoContent> {
        self.0.write(piece).map_err(no_content)
    }

    fn restart(&mut self) -> Result<(), NoContent> {
        self.0.restart().map_err(no_content)
    }

    fn is_stopped(&self) -> bool {
        self.0.is_stopped()
    }

    fn on_stop(&self, call: Box<dyn FnOnce() + Send>) {
        self.0.on_stop(call);
    }

    fn done(self: Box<Self>) -> Result<(), NoContent> {
        self.0.done().map_err(no_content)
    }

    fn fail(self: Box<Self>, why: NoContent) {
        self.0.fail(fetch_failed(why));
    }
}

/// Told once when a folder is not shown any more.
type Ended = Box<dyn FnOnce() + Send>;

/// A folder's connection with Windows, and who is told of its end.
struct Link {
    connection: Connection,
    /// What the folder is registered as.
    id: String,
    ended: Mutex<Option<Ended>>,
}

impl Link {
    /// Ends it, and tells so at the first time. **This blocks** until Windows asks nothing more.
    fn end(&self) {
        self.connection.end();
        let ended = self.ended.lock();
        let ended = ended.unwrap_or_else(PoisonError::into_inner).take();
        if let Some(ended) = ended {
            ended();
        }
    }
}

/// What the engine gets: the files of a connected folder.
struct Connected(Arc<Link>);

impl Placeholders for Connected {
    /// Any program of the user's can take the registration back, and Windows removes the online-only files with it.
    fn is_up(&self, root: &SyncRoot) -> Result<bool, DiskError> {
        let is_up = cloud::is_registered(root.path(), &self.0.id)
            .map_err(|error| on_disk("look whether Windows still knows the folder", error))?;
        if !is_up {
            tracing::warn!("somebody has taken a folder with files on demand out of Windows' list");
            // The host shows the folder again once it hears of the end, and the old connection is gone by then.
            self.0.end();
        }
        Ok(is_up)
    }

    /// They go with the registration.
    fn are_in_the_users_folder(&self) -> bool {
        true
    }

    fn quiet_before_freeing(&self) -> Duration {
        YOUNG
    }

    fn mark(
        &self,
        root: &SyncRoot,
        path: &RelPath,
        state: &FileState,
    ) -> Result<Marking, DiskError> {
        self.look(root, path, state).map(|(marking, _)| marking)
    }

    fn look(
        &self,
        root: &SyncRoot,
        path: &RelPath,
        state: &FileState,
    ) -> Result<(Marking, Extras), DiskError> {
        let (file, _) = open_item_to_show(root.path(), path)?;
        let now = cloud::facts(&file).map_err(|error| on_disk("look at a file's mark", error))?;
        if !is_untouched(&now, state) {
            return Err(DiskError::NotFound);
        }
        let seen = match cloud::look(&file) {
            Ok(seen) => seen,
            Err(error) => {
                tracing::warn!(%error, "whether a file is online only cannot be read");
                return Ok((Marking::Unknown, Extras::NONE));
            }
        };
        // An empty file is never told to Windows as synced: it would be taken for online only.
        let is_settled = seen.size == 0 || seen.is_placeholder && seen.is_in_sync;
        let extras = extras(&file, seen.is_placeholder, is_settled);
        Ok((marking(&seen), extras))
    }

    fn has_pins(&self) -> bool {
        true
    }

    fn look_at_folder(&self, root: &SyncRoot, path: &RelPath) -> Result<Extras, DiskError> {
        let folder = open_to_show(root, path)?;
        let seen = cloud::look(&folder).map_err(|error| on_disk("look at a folder", error))?;
        // The sync folder is Windows' own business: it was told of it when it was registered.
        let is_settled = path.is_root() || seen.is_placeholder && seen.is_in_sync;
        Ok(extras(&folder, seen.is_placeholder, is_settled))
    }

    fn show_pin(
        &self,
        root: &SyncRoot,
        path: &RelPath,
        before: Pin,
        pin: Pin,
    ) -> Result<bool, DiskError> {
        let failed = |error| on_disk("show what is wanted of a file", error);
        let item = open_to_show(root, path)?;
        if pin_of(cloud::pin(&item).map_err(failed)?) != before {
            return Ok(false);
        }
        let pin = match pin {
            Pin::None => cloud::Pin::None,
            Pin::Keep => cloud::Pin::Keep,
            Pin::Free => cloud::Pin::Free,
        };
        cloud::set_pin(&item, pin, false).map_err(failed)?;
        // Were it only said to be written, the next look would find another, and take that for a word of the user's.
        Ok(cloud::pin(&item).map_err(failed)? == pin)
    }

    fn settle_folder(
        &self,
        root: &SyncRoot,
        path: &RelPath,
        id: &RemoteId,
    ) -> Result<(), DiskError> {
        cloud::settle_folder(&open_to_show(root, path)?, id.as_str())
            .map_err(|error| on_disk("tell Windows of a folder", error))
    }

    fn create(
        &self,
        root: &SyncRoot,
        (folder, name): (&RelPath, &Name),
        _: TempName,
        shows: &Shows,
    ) -> Result<(), DiskError> {
        let mark = mark_for(shows)?;
        let folder = open_to_show(root, folder)?;
        cloud::create(&folder, name.as_os_str(), &mark).map_err(|why| match why {
            NotMade::Occupied => DiskError::Occupied,
            NotMade::InUse => DiskError::InUse,
            NotMade::System(error) => on_disk("make an online-only file", error),
            why => on_disk("make an online-only file", io::Error::other(why)),
        })
    }

    fn hold<'a>(
        &'a self,
        root: &'a SyncRoot,
        path: &RelPath,
        purpose: HeldFor,
    ) -> Result<Box<dyn HeldFile + 'a>, NotHeld> {
        let purpose = match purpose {
            HeldFor::Freeing => Purpose::Free,
            HeldFor::Renewing => Purpose::Renew,
            HeldFor::Removing => Purpose::Remove,
        };
        let file = match open_item_to_show(root.path(), path) {
            Ok((file, _)) => file,
            Err(DiskError::NotFound) => return Err(NotHeld::NotThere),
            Err(error) => return Err(error.into()),
        };
        let held = self
            .0
            .connection
            .hold(&file, purpose)
            .map_err(|why| match why {
                NotHeldHere::InUse => NotHeld::InUse,
                NotHeldHere::NotThere => NotHeld::NotThere,
                NotHeldHere::System(error) => NotHeld::Disk(on_disk("hold a file", error)),
                why => NotHeld::Disk(on_disk("hold a file", io::Error::other(why))),
            })?;
        Ok(Box::new(HeldHere(held)))
    }

    fn fetch(&self, root: &SyncRoot, path: &RelPath, then: WhenFetched) {
        match open_item_to_show(root.path(), path) {
            Ok((file, _)) => self
                .0
                .connection
                .fetch(&file, move |came| then(came.map_err(no_content))),
            Err(DiskError::NotFound | DiskError::NotAFolder) => then(Err(NoContent::Changed)),
            Err(error) => {
                tracing::warn!(%error, "a file that is to be downloaded cannot be opened");
                then(Err(NoContent::Disk));
            }
        }
    }

    fn stop_item(&self, id: &str) {
        self.0.connection.stop_item(id);
    }
}

/// Opens what is at `path` for looking; the sync folder itself for the empty one.
fn open_to_show(root: &SyncRoot, path: &RelPath) -> Result<File, DiskError> {
    if path.is_root() {
        open_folder_to_show(root.path())
    } else {
        open_item_to_show(root.path(), path).map(|(item, _)| item)
    }
}

/// What Explorer shows of the open `item`. Only a placeholder can have a pin.
fn extras(item: &File, is_placeholder: bool, is_settled: bool) -> Extras {
    let pin = is_placeholder.then(|| cloud::pin(item));
    let pin = pin.and_then(|pin| {
        pin.inspect_err(|error| tracing::warn!(%error, "what Explorer shows cannot be read"))
            .ok()
    });
    Extras {
        pin: pin.map(pin_of),
        is_settled,
    }
}

fn pin_of(pin: cloud::Pin) -> Pin {
    match pin {
        cloud::Pin::None => Pin::None,
        cloud::Pin::Keep => Pin::Keep,
        cloud::Pin::Free => Pin::Free,
    }
}

/// A file nobody else gets at.
struct HeldHere<'a>(Held<'a>);

impl HeldHere<'_> {
    fn facts(&self) -> Result<Facts, DiskError> {
        self.0
            .facts()
            .map_err(|error| on_disk("look at a held file", error))
    }

    fn seen(&self) -> Result<Seen, DiskError> {
        self.0
            .look()
            .map_err(|error| on_disk("read a held file's mark", error))
    }

    /// Its whole mark, if that is `old`.
    fn mark_that_is(&self, old: &OnlineMark) -> Result<Mark, NotDone> {
        let seen = self.seen()?;
        match seen.marked() {
            Marked::OnlineOnly(now) if shown_mark(&seen, &now) == *old => Ok(now),
            _ => Err(NotDone::Changed),
        }
    }
}

impl HeldFile for HeldHere<'_> {
    fn is_as(&self, state: &FileState) -> Result<bool, DiskError> {
        Ok(is_untouched(&self.facts()?, state))
    }

    fn marking(&self) -> Result<Marking, DiskError> {
        Ok(marking(&self.seen()?))
    }

    fn is_empty(&self) -> Result<bool, DiskError> {
        let seen = self.seen()?;
        let is_online = matches!(seen.marked(), Marked::OnlineOnly(_));
        let is_whole = seen.is_recalled && !seen.is_unsettled();
        Ok(seen.size == 0 || seen.on_disk == 0 && is_online && is_whole)
    }

    fn is_nobodys(&self) -> Result<bool, DiskError> {
        Ok(self.seen()?.is_nobodys())
    }

    fn read_at(&self, buffer: &mut [u8], at: u64) -> Result<usize, DiskError> {
        self.0
            .read_at(buffer, at)
            .map_err(|error| on_disk("read a held file", error))
    }

    fn stand_for(&self, old: Option<&OnlineMark>, shows: &Shows) -> Result<(), NotDone> {
        let new = mark_for(shows)?;
        let done = match old {
            Some(old) => self.0.renew(&self.mark_that_is(old)?, &new),
            None => self.0.mark(&new),
        };
        done.map_err(|why| not_done("mark a held file anew", why))
    }

    fn free(&self, state: &FileState, shows: &Shows) -> Result<(), NotDone> {
        let now = self.facts()?;
        if !is_untouched(&now, state) {
            return Err(NotDone::Changed);
        }
        if is_young(now.modified, SystemTime::now()) {
            return Err(NotDone::InUse);
        }
        (self.0.free(&mark_for(shows)?, &now))
            .map_err(|why| not_done("give the space of a file back", why))
    }

    fn settle(&self, state: &FileState, shows: &Shows) -> Result<(), NotDone> {
        let now = self.facts()?;
        if !is_untouched(&now, state) {
            return Err(NotDone::Changed);
        }
        (self.0.settle(&mark_for(shows)?, &now))
            .map_err(|why| not_done("tell Windows that a file is as on the drive", why))
    }

    fn remove(&self, old: &OnlineMark) -> Result<(), NotDone> {
        let now = self.mark_that_is(old)?;
        (self.0.remove(&now)).map_err(|why| not_done("remove an online-only file", why))
    }
}

/// Files on demand through the Cloud Files API.
pub(crate) struct CloudFiles {
    /// Where contents wait until all of one is here.
    spool: PathBuf,
}

impl CloudFiles {
    /// Contents wait in `spool`, which is made when a folder is shown, for the user alone.
    pub(crate) fn new(spool: PathBuf) -> Self {
        Self { spool }
    }
}

/// Why `folder` cannot have such files, as the interface tells it (DESIGN §20.2).
fn answer(refused: &Refused) -> WhenOpened {
    let (result, file_system) = match refused {
        Refused::TooOld => (WhenOpenedResult::WindowsTooOld, None),
        Refused::NotNtfs(kind) => (WhenOpenedResult::NotNtfs, Some(kind.clone())),
        Refused::NotAllowed => (WhenOpenedResult::NotAllowed, None),
        _ => (WhenOpenedResult::Unknown, None),
    };
    let details = match refused {
        Refused::OfAnother(program) => format!(
            "The folder is in one that {program} keeps in sync. Windows lets only one program do that. Choose a folder \
             outside it."
        ),
        refused => chain(refused),
    };
    WhenOpened {
        file_system,
        details: Some(details),
        ..WhenOpened::new(result)
    }
}

fn not_shown(refused: &Refused) -> NotShown {
    NotShown {
        why: match refused {
            Refused::NotAllowed => FilesUnavailable::NotAllowed,
            Refused::OfAnother(_) => FilesUnavailable::PlaceTaken,
            _ => FilesUnavailable::System,
        },
        details: answer(refused).details.unwrap_or_default(),
        command: None,
        place: None,
    }
}

/// The program whose icon stands for a folder: the window, which is beside this one.
fn icon() -> Option<PathBuf> {
    let own = std::env::current_exe().ok()?;
    let window = own.with_file_name("asya-drive.exe");
    Some(if window.is_file() { window } else { own })
}

/// Registers and connects the folder. **This blocks.** With it comes what it is registered as, and the folder contents wait
/// in, held open.
fn start(
    folder: &Path,
    spool: PathBuf,
    supply: Arc<Supply>,
) -> Result<(Connection, String, OwnFolder), Refused> {
    let waiting = OwnFolder::open(&spool).map_err(|why| {
        Refused::System(match why {
            NotOpened::NotOurs => io::Error::other(format!("{} isn't ours", spool.display())),
            NotOpened::Io { source, .. } => source,
        })
    })?;
    let (id, icon) = (root_id(folder)?, icon());
    let root = Root {
        folder,
        id: &id,
        name: "Asya Drive",
        version: env!("CARGO_PKG_VERSION"),
        icon: icon.as_deref(),
    };
    // Windows has taken the online-only files away with the registration, if this folder ever had one. So that this is
    // not taken for the user's doing, and deleted on the drive as well, it is on the disk before there is a new one.
    let before_new = || SyncRoot::leave_unfinished(folder).map_err(io::Error::other);
    let contents = Arc::new(FromTheDrive {
        supply,
        folder: folder.to_owned(),
    });
    let started = Connection::start(&root, spool, contents, before_new)?;
    info!(
        is_new = started.is_new,
        "a folder shows its files on demand"
    );
    Ok((started.connection, id, waiting))
}

impl Means for CloudFiles {
    fn possible(&self, folder: &Path) -> WhenOpened {
        match cloud::possible(folder, None) {
            Ok(()) => WhenOpened::new(WhenOpenedResult::Possible),
            Err(refused) => answer(&refused),
        }
    }

    fn show(&self, what: Show) -> BoxFuture<'_, Result<Arc<dyn Shown>, NotShown>> {
        Box::pin(async move {
            let Show {
                storage,
                supply,
                ended,
                ..
            } = what;
            let (folder, spool) = (storage.clone(), self.spool.clone());
            let started = tokio::task::spawn_blocking(move || start(&folder, spool, supply)).await;
            let (connection, id, waiting) = match started {
                Ok(Ok(started)) => started,
                Ok(Err(refused)) => return Err(not_shown(&refused)),
                Err(error) => {
                    return Err(NotShown {
                        why: FilesUnavailable::System,
                        details: error.to_string(),
                        command: None,
                        place: None,
                    });
                }
            };
            Ok(Arc::new(Folder {
                link: Arc::new(Link {
                    connection,
                    id,
                    ended: Mutex::new(Some(ended)),
                }),
                place: storage,
                _waiting: waiting,
            }) as Arc<dyn Shown>)
        })
    }

    // `programs_in` names none. Nothing is moved here, and no program has a file through us: what it has open is the file on
    // the disk, which was whole before its first read, so it goes on with it after the registration and after us. One that
    // still waits for a content gets an error when the connection ends, as at any other end. Should Windows refuse to end the
    // registration while a file is open, that is an error before anything is gone, and the user is told. So nobody is asked to
    // close programs, for which Windows' Restart Manager would have to look at every file of the folder.

    /// Windows ends the connection of a program that is gone by itself.
    fn forget(&self, _: Going) -> BoxFuture<'_, Result<Option<Kept>, String>> {
        Box::pin(async { Ok(None) })
    }
}

/// A folder that is connected.
struct Folder {
    link: Arc<Link>,
    place: PathBuf,
    /// As long as this is open the way to it leads there.
    _waiting: OwnFolder,
}

impl Shown for Folder {
    fn placeholders(&self) -> Arc<dyn Placeholders> {
        Arc::new(Connected(Arc::clone(&self.link)))
    }

    fn fetches(&self) -> Vec<Fetch> {
        let under_way = self.link.connection.progress().into_iter();
        under_way
            .map(|fetch| Fetch {
                item: fetch.wanted.mark.item().to_owned(),
                path: fetch.wanted.path.and_then(|path| below(&self.place, &path)),
                program: fetch.wanted.program,
                size: fetch.wanted.mark.size(),
                written: fetch.written,
                since: fetch.since,
            })
            .collect()
    }

    fn stop_item(&self, item: &str) {
        self.link.connection.stop_item(item);
    }

    fn stop_fetches(&self) {
        self.link.connection.stop_fetches();
    }

    fn end(&self) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            let link = Arc::clone(&self.link);
            tokio::task::spawn_blocking(move || link.end())
                .await
                .map_err(|error| error.to_string())
        })
    }
}

/// `path`, which Windows says from the top of the disk on, from `folder` on; `None` when it is not in it.
fn below(folder: &Path, path: &Path) -> Option<PathBuf> {
    let names = |path: &Path| -> Vec<_> {
        let parts = path.components();
        parts
            .filter_map(|part| match part {
                Component::Normal(name) => Some(name.to_owned()),
                _ => None,
            })
            .collect()
    };
    let (folder, path) = (names(folder), names(path));
    let rest = path.strip_prefix(folder.as_slice())?;
    let none = PathBuf::new();
    (!rest.is_empty()).then(|| {
        rest.iter()
            .fold(none, |folder, name| join_below(&folder, name))
    })
}

fn marking(seen: &Seen) -> Marking {
    match seen.marked() {
        Marked::No => Marking::No,
        Marked::OnlineOnly(mark) => Marking::OnlineOnly(shown_mark(seen, &mark)),
        Marked::Damaged => Marking::Unknown,
    }
}

/// What the engine is told that a file with `mark` stands for. A crash can leave one half-way to its mark, which no program
/// can open ([`Seen::is_unsettled`]): it has a version that no drive gives, so it is never taken for up to date, and is
/// marked again.
fn shown_mark(seen: &Seen, mark: &Mark) -> OnlineMark {
    let shown = version_of(mark);
    if !seen.is_unsettled() {
        return shown;
    }
    OnlineMark {
        version: Version::new(&format!("unsettled:{}", mark.version())),
        ..shown
    }
}

/// How long nobody may have written to a file before its space is given back.
const YOUNG: Duration = Duration::from_secs(120);

/// Whether a file was written to a moment ago. A program can have closed it and still write through a map of it, which no
/// open handle shows; Windows refuses to empty most such files, and this leaves the others alone while they are worked on. A
/// time to come is no moment ago.
fn is_young(modified: Moment, now: SystemTime) -> bool {
    let Ok(seconds) = u64::try_from(modified.seconds) else {
        return false;
    };
    let then = UNIX_EPOCH + Duration::new(seconds, modified.nanos);
    now.duration_since(then).is_ok_and(|age| age < YOUNG)
}

/// Whether a file is the one that was seen as `state`, and nothing of it has changed.
fn is_untouched(now: &Facts, state: &FileState) -> bool {
    now.file == state.identity.inode
        && now.size == state.size
        && now.modified == moment(state.mtime)
        // No program sets that time.
        && now.changed == moment(state.ctime)
}

fn moment(time: Timestamp) -> Moment {
    Moment {
        seconds: time.sec(),
        nanos: time.nsec(),
    }
}

fn timestamp(moment: Moment) -> Option<Timestamp> {
    Timestamp::new(moment.seconds, moment.nanos)
}

/// The number is enough on NTFS, and `asya-drive-local` says so with this time for every file.
fn key(file: u64) -> FileKey {
    FileKey {
        inode: file,
        born: Timestamp::new(0, 0),
    }
}

fn version_of(mark: &Mark) -> OnlineMark {
    OnlineMark {
        id: RemoteId::new(mark.item()),
        version: Version::new(mark.version()),
    }
}

fn mark_for(shows: &Shows) -> Result<Mark, DiskError> {
    let (id, version) = (shows.mark.id.as_str(), shows.mark.version.as_str());
    Mark::new(id, version, shows.size, moment(shows.modified))
        .map_err(|problem| on_disk("mark a file as online only", io::Error::other(problem)))
}

fn fetch_failed(why: NoContent) -> FetchFailed {
    match why {
        NoContent::Offline => FetchFailed::Offline,
        NoContent::NoRoom => FetchFailed::NoRoom,
        NoContent::NotAllowed => FetchFailed::NotAllowed,
        NoContent::Changed => FetchFailed::Changed,
        NoContent::NotTheFile => FetchFailed::Incomplete,
        NoContent::Disk => FetchFailed::Disk,
        NoContent::Stopped => FetchFailed::Stopped,
        _ => FetchFailed::Failed,
    }
}

fn no_content(why: FetchFailed) -> NoContent {
    match why {
        // A drive that says nothing is as good as none.
        FetchFailed::Offline | FetchFailed::Silent => NoContent::Offline,
        FetchFailed::NoRoom => NoContent::NoRoom,
        FetchFailed::NotAllowed => NoContent::NotAllowed,
        FetchFailed::Changed => NoContent::Changed,
        FetchFailed::Incomplete => NoContent::NotTheFile,
        FetchFailed::Disk => NoContent::Disk,
        FetchFailed::Stopped | FetchFailed::Interrupted => NoContent::Stopped,
        _ => NoContent::Failed,
    }
}

fn not_done(what: &'static str, why: NotDoneHere) -> NotDone {
    match why {
        NotDoneHere::Changed => NotDone::Changed,
        NotDoneHere::InUse => NotDone::InUse,
        NotDoneHere::SeveralNames => NotDone::SeveralNames,
        NotDoneHere::System(error) => NotDone::Disk(on_disk(what, error)),
        why => NotDone::Disk(on_disk(what, io::Error::other(why))),
    }
}

/// What Windows said while doing `what`, as the engine tells a full disk from a forbidden file.
fn on_disk(what: &'static str, source: io::Error) -> DiskError {
    match source.kind() {
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => DiskError::NoSpace,
        io::ErrorKind::PermissionDenied => DiskError::Denied { what },
        io::ErrorKind::ReadOnlyFilesystem => DiskError::ReadOnly,
        io::ErrorKind::NotFound => DiskError::NotFound,
        _ => DiskError::Io { what, source },
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use super::*;

    #[test]
    fn a_path_of_windows_is_told_from_the_folder_on() {
        let folder = Path::new(r"C:\Users\ada\Drive");
        let told = |path: &str| below(folder, Path::new(path));
        let inside = told(r"\Users\ada\Drive\a\b.txt").unwrap();
        assert_eq!(inside.as_os_str(), "a/b.txt");
        assert_eq!(told(r"\Users\ada\Drive"), None);
        assert_eq!(told(r"\Users\ada\Other\b.txt"), None);
    }

    #[test]
    fn a_refusal_has_the_code_the_interface_knows() {
        let ntfs = answer(&Refused::NotNtfs("exFAT".to_owned()));
        assert_eq!(ntfs.result, WhenOpenedResult::NotNtfs);
        assert_eq!(ntfs.file_system.as_deref(), Some("exFAT"));
        let old = answer(&Refused::TooOld);
        assert_eq!(old.result, WhenOpenedResult::WindowsTooOld);
        // The interface has no words of its own for it, and shows these.
        let not_running = answer(&Refused::NotRunning);
        assert_eq!(not_running.result, WhenOpenedResult::Unknown);
        assert!(not_running.details.unwrap().contains("isn't running"));
        assert_eq!(
            not_shown(&Refused::NotRunning).why,
            FilesUnavailable::System
        );
        let other = Refused::OfAnother("OneDrive".to_owned());
        assert_eq!(answer(&other).result, WhenOpenedResult::Unknown);
        assert!(answer(&other).details.unwrap().contains("OneDrive"));
        assert_eq!(not_shown(&other).why, FilesUnavailable::PlaceTaken);
    }

    /// What a crash left half-way to its mark is never up to date, and is nobody's content.
    #[test]
    fn a_file_between_two_marks_is_told_as_none_of_a_drive() {
        let modified = Moment {
            seconds: 1,
            nanos: 0,
        };
        let mark = Mark::new("item", "hash:h", 10, modified).unwrap();
        let seen = |identity: Vec<u8>| Seen {
            is_placeholder: true,
            identity,
            size: 10,
            on_disk: 0,
            edited: 0,
            is_in_sync: true,
            is_recalled: true,
        };
        let version = |seen: &Seen| match marking(seen) {
            Marking::OnlineOnly(mark) => mark.version.as_str().to_owned(),
            other => panic!("{other:?}"),
        };
        assert_eq!(version(&seen(mark.identity())), "hash:h");
        assert_eq!(version(&seen(mark.unsettled())), "unsettled:hash:h");
    }

    #[test]
    fn a_file_somebody_just_wrote_to_is_young() {
        let now = UNIX_EPOCH + Duration::from_secs(1000);
        let young = |seconds| is_young(Moment { seconds, nanos: 0 }, now);
        assert!(young(1000) && young(881));
        assert!(!young(880) && !young(0) && !young(-5));
        assert!(!young(1001), "a clock that was wrong keeps nothing");
    }

    /// A file of a scan is found again by what Windows calls it.
    #[test]
    fn both_sides_know_a_file_by_the_same_number() {
        let folder = crate::testing::temporary_folder();
        std::fs::write(folder.path().join("a"), "one").unwrap();
        let path = RelPath::root().join(&Name::from_disk("a").unwrap());
        let (file, _) = open_item_to_show(folder.path(), &path).unwrap();
        let facts = cloud::facts(&file).unwrap();
        assert_eq!((facts.size, facts.names), (3, 1));
        assert_eq!(cloud::look(&file).unwrap().marked(), Marked::No);
        assert_eq!(root_id(folder.path()).unwrap().len(), 16);
    }
}
