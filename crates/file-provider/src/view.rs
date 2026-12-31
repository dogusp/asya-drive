//! What the system sees of a storage folder, and what it does there.
//!
//! Every question of the extension comes to [`View::ask`]. What changes something is done one after the other, and each
//! can be done twice: the system asks again after every error, crash and restart. It is told "done" only when the
//! storage folder has it on the disk.
//!
//! Three locks, taken in this order: `turn` (whoever changes the storage folder for the system, or looks at all of
//! it), the gate of [`Storage`] (one file), `index`. The engine holds the gate for a file while it has the system give
//! up its copy, and needs only `index` for that.

use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io,
    os::unix::fs::{FileExt as _, PermissionsExt as _},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant, SystemTime},
};

use asya_drive_engine::{Kept, NoContent, NotDone};
use asya_drive_local::{Name, RelPath, Timestamp};
use rustix::fs::{AtFlags, Mode, OFlags};

use crate::{
    files::{self, At, Kind, Seen},
    index::{Facts, Found, Index, IndexError, Known, ROOT},
    mark::{self, Marked},
    message::{self, Ask, Asked, Item, New, Refusal, Tell, Time},
    storage::{InUse, Storage, Waiting, held},
};

/// How many items go into one answer.
const PAGE: usize = 400;
/// How long after its content was copied an item is not taken for given up because a list lacks it.
const SETTLING: Duration = Duration::from_secs(60);
/// How many files the system is asked at once to take over that came by themselves.
const ARRIVALS: usize = 500;
/// What the system makes for itself in every folder.
const LEFT_OUT: [&str; 2] = [".DS_Store", "Icon\r"];

/// Takes an answer and the file that goes with it. For a fetch it is called several times, with
/// [`Tell::Progress`] before the last.
pub type Reply = Arc<dyn Fn(Tell, Option<File>) + Send + Sync>;

/// What made the system wait, and is over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolved {
    /// The drive, or the daemon, can be reached again.
    Offline,
}

/// Why the system did not give up its copy of a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotEvicted;

/// What only the system can do. All but [`evict`](Self::evict) return at once.
pub trait Outside: Send + Sync + 'static {
    /// Something changed: the system asks what.
    fn signal(&self);

    /// Something it waits for is over.
    fn resolved(&self, what: Resolved);

    /// Has it give up its copy of the content of an item. **This blocks.**
    ///
    /// # Errors
    ///
    /// The file is open or has an edit we have not been told of, or the system does not answer.
    fn evict(&self, id: &str) -> Result<(), NotEvicted>;

    /// Has it take over the contents of these items, which are here.
    fn download(&self, ids: Vec<String>);

    /// Our identifiers mean nothing any more: it offers everything it has anew.
    fn import_again(&self);
}

/// The files whose content the system gave up, so that their space can be given back here too.
type Freed = Box<dyn Fn(Vec<PathBuf>) + Send + Sync>;

/// A storage folder as macOS shows it.
pub struct View {
    storage: Arc<Storage>,
    outside: Arc<dyn Outside>,
    freed: Freed,
    /// This computer's name, for the names of second versions.
    device: String,
    turn: Mutex<()>,
    index: Mutex<Index>,
    asks: Mutex<Asks>,
    /// When the system got a content.
    recent: Mutex<HashMap<i64, Instant>>,
    listed: Mutex<Listed>,
    /// The system was told that the drive cannot be reached.
    is_offline: AtomicBool,
    asked_to_import: Mutex<Option<Instant>>,
}

/// What the extension waits for, on the connection there is.
#[derive(Default)]
struct Asks {
    /// Its number. What was asked on another one is of no use to anybody.
    connection: u64,
    /// Contents that are being copied by the extension, by the number of its question.
    copies: HashMap<u64, (InUse, i64)>,
    /// Contents it waits for.
    waits: HashMap<u64, Waiting>,
    /// Questions it gave up before their answer was begun: the word of that can be faster than the question.
    over: HashSet<u64>,
}

impl Asks {
    /// Whether nobody waits for the answer to question `n` any more. A question is only asked about once it is over.
    fn is_over(&mut self, connection: u64, n: u64) -> bool {
        self.connection != connection || self.over.remove(&n)
    }
}

/// The system's list of the contents it has, as far as it has come. The parts are answered side by side, so they come in
/// any order.
#[derive(Default)]
struct Listed {
    list: u64,
    /// How many parts there are; none once all of them were used.
    of: u32,
    parts: HashSet<u32>,
    ids: HashSet<i64>,
}

/// Whose an identifier is.
enum Whose {
    /// The number of an item, by this index.
    Ours(i64),
    /// We gave it, by an index that is gone.
    Older,
    /// The system's own, for something we have not been told of.
    Foreign,
}

/// What is in a folder that is to be deleted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Below {
    /// Only what the system was or will be told of.
    Known,
    /// Something it was not.
    News,
    /// Something that is never shown, such as a link.
    Others,
}

impl std::fmt::Debug for View {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("View").finish_non_exhaustive()
    }
}

/// Why something is not done, as the system is told.
struct No {
    why: Refusal,
    item: Option<Box<Item>>,
}

impl From<Refusal> for No {
    fn from(why: Refusal) -> Self {
        Self { why, item: None }
    }
}

impl From<IndexError> for No {
    fn from(error: IndexError) -> Self {
        tracing::error!(error = %error, cause = ?std::error::Error::source(&error), "macOS is asked to wait");
        Refusal::Later.into()
    }
}

impl From<io::Error> for No {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => Refusal::NoRoom.into(),
            _ => {
                tracing::warn!(%error, "something could not be done for macOS, which asks again");
                Refusal::Later.into()
            }
        }
    }
}

impl From<No> for Tell {
    fn from(No { why, item }: No) -> Self {
        Self::Refused {
            why,
            item: item.map(|item| *item),
        }
    }
}

type Answer<T = Tell> = Result<T, No>;

/// A content that came from the system, beside the files. It is deleted if nothing becomes of it.
struct Received<'a> {
    storage: &'a Storage,
    name: String,
    file: File,
}

impl Drop for Received<'_> {
    fn drop(&mut self) {
        if let Err(error) = self.storage.forget(&self.name)
            && error.kind() != io::ErrorKind::NotFound
        {
            tracing::warn!(%error, "what was put aside stays there until the next start");
        }
    }
}

impl Received<'_> {
    fn at(&self) -> At<'_> {
        At(self.storage.aside(), self.name.as_ref())
    }
}

fn wire(time: Timestamp) -> Time {
    Time {
        s: time.sec(),
        n: time.nsec(),
    }
}

fn refusal(why: NoContent) -> Refusal {
    match why {
        NoContent::Offline => Refusal::Offline,
        NoContent::NoRoom => Refusal::NoRoom,
        NoContent::NotAllowed => Refusal::NotAllowed,
        NoContent::Stopped => Refusal::Stopped,
        _ => Refusal::Later,
    }
}

/// A path that came out of the index or the folder itself.
fn relative(path: &Path) -> io::Result<RelPath> {
    let mut whole = RelPath::root();
    for name in path {
        whole = whole.join(&Name::from_disk(name).map_err(|_| io::ErrorKind::InvalidInput)?);
    }
    Ok(whole)
}

/// What the system makes for itself, and nobody is shown or told of.
fn is_left_out(name: &std::ffi::OsStr) -> bool {
    LEFT_OUT.iter().any(|left_out| name == *left_out)
}

/// Whether both have the same bytes.
fn is_same_content(one: &File, other: &File) -> io::Result<bool> {
    let size = one.metadata()?.len();
    if other.metadata()?.len() != size {
        return Ok(false);
    }
    let (mut first, mut second) = (vec![0; 256 * 1024], vec![0; 256 * 1024]);
    let mut at = 0;
    while at < size {
        let read = one.read_at(&mut first, at)?;
        if read == 0 {
            return Ok(false);
        }
        match other.read_exact_at(&mut second[..read], at) {
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(false),
            done => done?,
        }
        if first[..read] != second[..read] {
            return Ok(false);
        }
        at += read as u64;
    }
    Ok(true)
}

/// The name of the second version of a file, as the engine names such.
fn copy_name(name: &str, device: &str, number: u32) -> String {
    let (stem, extension) = match name.rfind('.') {
        Some(at) if at > 0 => name.split_at(at),
        _ => (name, ""),
    };
    // It gets no longer than a disk takes: 255 units of UTF-16, and bytes elsewhere.
    let device: String = device
        .chars()
        .filter(|c| !matches!(c, '/' | ':' | '\0'))
        .take(20)
        .collect();
    let note = if number == 1 {
        format!(" (conflict, {device})")
    } else {
        format!(" (conflict, {device}, {number})")
    };
    let room = 255_usize.saturating_sub(note.len() + extension.len());
    let end = (0..=stem.len().min(room))
        .rev()
        .find(|at| stem.is_char_boundary(*at));
    format!("{}{note}{extension}", &stem[..end.unwrap_or(0)])
}

impl View {
    /// What is in `storage`, as the system was shown it before, by the index in `index`. `device` is this computer's
    /// name. `freed` is told of files whose content the system gave up. **This blocks**, for a look at the whole folder.
    ///
    /// # Errors
    ///
    /// [`IndexError`] when nothing can be written there.
    pub fn open(
        storage: Arc<Storage>,
        index: &Path,
        outside: Arc<dyn Outside>,
        device: String,
        freed: Freed,
    ) -> Result<Arc<Self>, IndexError> {
        let view = Arc::new(Self {
            index: Mutex::new(Index::open(index)?),
            storage,
            outside,
            freed,
            device,
            turn: Mutex::default(),
            asks: Mutex::default(),
            recent: Mutex::default(),
            listed: Mutex::default(),
            is_offline: AtomicBool::new(false),
            asked_to_import: Mutex::default(),
        });
        let this = Arc::downgrade(&view);
        view.storage
            .before_freeing(Box::new(move |path| give_up(&this, path)));
        view.look()?;
        Ok(view)
    }

    /// The name of what the system knows from us. The system's part keeps it with the domain.
    #[must_use]
    pub fn epoch(&self) -> String {
        held(&self.index).epoch().to_owned()
    }

    /// macOS made the folder anew, so it has no content of anything yet. To be called before anything is linked to it.
    ///
    /// # Errors
    ///
    /// [`IndexError`].
    pub fn has_a_new_folder(&self) -> Result<(), IndexError> {
        held(&self.recent).clear();
        held(&self.index).nothing_copied()
    }

    /// Whether programs made links or special files in the folder that macOS shows, as far as we know.
    ///
    /// # Errors
    ///
    /// [`IndexError`].
    pub fn may_have_more(&self) -> Result<bool, IndexError> {
        Ok(!held(&self.index).left_out()?.is_empty())
    }

    /// How many links and special files programs made in the folder that macOS shows at `shown`. They do not sync, so
    /// they are nowhere else, and would go with that folder. Those that are not there are forgotten, but only when macOS
    /// itself said just now that the folder is at that place (`is_named`). **This blocks.**
    ///
    /// # Errors
    ///
    /// [`IndexError`].
    pub fn only_in_the_copy(&self, shown: &Path, is_named: bool) -> Result<u64, IndexError> {
        let left_out = held(&self.index).left_out()?;
        let mut count = 0;
        for left in left_out {
            // Where nobody knows its folder it may be there.
            let is_there = left.folder.is_none_or(|folder| {
                match std::fs::symlink_metadata(shown.join(folder).join(&left.name)) {
                    Ok(what) => Seen::of(&what).kind == Kind::Other,
                    // What cannot be looked at may be there.
                    Err(error) => !matches!(
                        error.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                    ),
                }
            });
            if is_there {
                count += 1;
            } else if is_named {
                held(&self.index).left_out_gone(left.parent, &left.name)?;
            }
        }
        Ok(count)
    }

    /// The connection with this number is about to be made, which no other one ever had. What was asked on an earlier
    /// one is over.
    pub fn begins(&self, connection: u64) {
        self.forget_asks(|now| {
            *now = connection;
            true
        });
    }

    /// The extension is there again. What was asked before is asked anew.
    pub fn connected(&self) {
        self.outside.resolved(Resolved::Offline);
        self.outside.signal();
    }

    /// The connection with this number is gone: nobody copies or waits any more, and what is still being worked on for it
    /// begins neither.
    pub fn ends(&self, connection: u64) {
        self.forget_asks(|now| {
            let is_this = *now == connection;
            if is_this {
                *now = 0;
            }
            is_this
        });
    }

    /// Forgets what was asked if `of` the connection says so, which may give another one its place.
    fn forget_asks(&self, of: impl FnOnce(&mut u64) -> bool) {
        let old = {
            let mut asks = held(&self.asks);
            if !of(&mut asks.connection) {
                return;
            }
            let connection = asks.connection;
            std::mem::replace(
                &mut *asks,
                Asks {
                    connection,
                    ..Asks::default()
                },
            )
        };
        for waiting in old.waits.into_values() {
            waiting.leave();
        }
        *held(&self.listed) = Listed::default();
    }

    /// Looks at the whole storage folder, and has the system ask when something changed. To be called after every change
    /// of the engine's, a moment later. `true`: something is not where it was, and has to be looked for once more, soon.
    /// **This blocks.**
    ///
    /// # Errors
    ///
    /// [`IndexError`].
    pub fn look(&self) -> Result<bool, IndexError> {
        let _turn = held(&self.turn);
        let news = self.take_in()?;
        if self.is_offline.swap(false, Ordering::SeqCst) {
            self.outside.resolved(Resolved::Offline);
        }
        Ok(news)
    }

    /// [`look`](Self::look), for one whose turn it is.
    fn take_in(&self) -> Result<bool, IndexError> {
        let before = held(&self.index).all()?;
        let (found, is_whole) = self.scan(&before);
        let news = held(&self.index).take_in(&found, is_whole)?;
        if news.any {
            self.outside.signal();
        }
        if !news.arrived.is_empty() {
            // The others show their cloud until they are opened, which fetches nothing.
            let ids = news.arrived.iter().take(ARRIVALS).map(|id| self.id(*id));
            self.outside.download(ids.collect());
        }
        Ok(news.look_again)
    }

    /// Everything that is there and can be shown, folders before what is in them, and whether all could be read.
    fn scan(&self, before: &HashMap<PathBuf, Known>) -> (Vec<Found>, bool) {
        let mut found = Vec::new();
        let mut is_whole = true;
        let mut folders = vec![PathBuf::new()];
        while let Some(folder) = folders.pop() {
            let entries = match std::fs::read_dir(self.storage.root().join(&folder)) {
                Ok(entries) => entries,
                // It went meanwhile. What was in it is looked for twice before it counts as gone.
                Err(error)
                    if error.kind() == io::ErrorKind::NotFound
                        && !folder.as_os_str().is_empty() =>
                {
                    continue;
                }
                Err(error) => {
                    tracing::warn!(%error, "a folder cannot be read, so nothing counts as gone");
                    is_whole = false;
                    continue;
                }
            };
            for entry in entries {
                let Ok(entry) = entry else {
                    is_whole = false;
                    continue;
                };
                let name = entry.file_name();
                if Name::from_disk(&name).is_ok_and(|name| name.is_ours()) || is_left_out(&name) {
                    continue;
                }
                let path = folder.join(&name);
                let seen = match entry.metadata() {
                    Ok(what) => Seen::of(&what),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                    Err(_) => {
                        is_whole = false;
                        continue;
                    }
                };
                let known = before.get(&path);
                let base = self.storage.root();
                match self.facts(base, &path, &seen, known.map(|known| &known.facts)) {
                    Ok(Some(facts)) => {
                        if facts.folder {
                            folders.push(path.clone());
                        }
                        found.push(Found { path, facts });
                    }
                    Ok(None) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    // It is there and closed to us: what the system was shown of it stays.
                    Err(_) => {
                        if let Some(known) = known {
                            let facts = known.facts.clone();
                            found.push(Found { path, facts });
                        }
                    }
                }
            }
        }
        (found, is_whole)
    }

    fn is_kept(&self, path: &Path) -> bool {
        let is_at_top = path
            .parent()
            .is_none_or(|above| above.as_os_str().is_empty());
        let kept = self.storage.contents().state(path).map(|state| state.kept);
        // What is chosen for the whole folder is said of each thing in it.
        kept == Some(Kept::Chosen) || (is_at_top && kept == Some(Kept::ByFolder))
    }

    /// What is told of the item at `path` in `base`; `None` when nothing is: it is no file or folder, or its mark is damaged and
    /// it was not known before. `before` is what was known of it.
    fn facts(
        &self,
        base: &Path,
        path: &Path,
        seen: &Seen,
        before: Option<&Facts>,
    ) -> io::Result<Option<Facts>> {
        let facts = |version, online| Facts {
            folder: seen.kind == Kind::Folder,
            key: seen.key,
            size: if seen.kind == Kind::Folder {
                0
            } else {
                seen.size
            },
            modified: seen.modified,
            changed: seen.changed,
            version,
            online,
            kept: self.is_kept(path),
        };
        match seen.kind {
            Kind::Other => return Ok(None),
            Kind::Folder => return Ok(Some(facts(String::new(), false))),
            Kind::File => {}
        }
        // An attribute that changes moves this time too, so what was read of it then still holds.
        if let Some(before) = before
            && (before.key, before.changed) == (seen.key, seen.changed)
        {
            return Ok(Some(Facts {
                kept: self.is_kept(path),
                ..before.clone()
            }));
        }
        let file = files::open(base, &relative(path)?, false)?;
        self.facts_of(path, &file, before)
    }

    /// The same of an open file.
    fn facts_of(
        &self,
        path: &Path,
        file: &File,
        before: Option<&Facts>,
    ) -> io::Result<Option<Facts>> {
        let seen = Seen::of_file(file)?;
        let Some(version) = mark::version(file, &seen)? else {
            return Ok(before.cloned());
        };
        let shows = match mark::read(file)? {
            Marked::OnlineOnly(shows) => Some(shows),
            _ => None,
        };
        Ok(Some(Facts {
            folder: false,
            key: seen.key,
            size: shows.as_ref().map_or(seen.size, |shows| shows.size),
            modified: shows.as_ref().map_or(seen.modified, |shows| shows.modified),
            changed: seen.changed,
            version,
            online: shows.is_some(),
            kept: self.is_kept(path),
        }))
    }

    fn id(&self, id: i64) -> String {
        if id == ROOT {
            message::ROOT.to_owned()
        } else {
            format!("{}-{id}", held(&self.index).epoch())
        }
    }

    fn whose(&self, id: &str) -> Whose {
        if id == message::ROOT {
            return Whose::Ours(ROOT);
        }
        let parts = id.rsplit_once('-').and_then(|(epoch, id)| {
            let is_epoch = epoch.len() == 16
                && (epoch.bytes()).all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'));
            let id = id.parse::<i64>().ok().filter(|id| *id > ROOT)?;
            is_epoch.then_some((epoch, id))
        });
        match parts {
            None => Whose::Foreign,
            Some((epoch, id)) if epoch == held(&self.index).epoch() => Whose::Ours(id),
            Some(_) => Whose::Older,
        }
    }

    /// The number in an identifier. One of another index means nothing here, and must never be taken for something
    /// that is gone: the system offers everything anew. One of the system's own is of something it has yet to tell us of.
    fn number(&self, id: &str) -> Answer<i64> {
        match self.whose(id) {
            Whose::Ours(id) => Ok(id),
            Whose::Older => Err(self.import_again()),
            Whose::Foreign => Err(Refusal::Later.into()),
        }
    }

    fn import_again(&self) -> No {
        // Until it is through, a list of what it has is not whole.
        if let Err(error) = held(&self.index).set_importing(true) {
            return error.into();
        }
        let mut asked = held(&self.asked_to_import);
        if asked.is_none_or(|asked| asked.elapsed() > Duration::from_secs(60)) {
            *asked = Some(Instant::now());
            tracing::warn!(
                "macOS knows the files by other names than we do, and is asked for all of them"
            );
            self.outside.import_again();
        }
        Refusal::Later.into()
    }

    fn known(&self, id: &str) -> Answer<Known> {
        let id = self.number(id)?;
        let known = held(&self.index).get(id)?;
        known.ok_or_else(|| Refusal::NoSuchItem.into())
    }

    /// Where a known item is. While only the folder it is in is gone the next look says what became of the item.
    fn path(&self, id: i64) -> Answer<PathBuf> {
        let path = held(&self.index).path(id)?;
        path.ok_or_else(|| Refusal::Later.into())
    }

    /// Where a folder is that something is to be put into.
    fn folder_path(&self, id: i64) -> Answer<PathBuf> {
        let path = held(&self.index).path(id)?;
        path.ok_or_else(|| Refusal::NoSuchFolder.into())
    }

    fn item(&self, known: &Known) -> Item {
        self.item_with(known, &known.facts)
    }

    fn item_with(&self, known: &Known, facts: &Facts) -> Item {
        Item {
            id: self.id(known.id),
            parent: self.id(known.parent),
            name: known.name.clone(),
            folder: facts.folder,
            size: facts.size,
            modified: wire(facts.modified),
            version: facts.version.clone(),
            kept: facts.kept,
        }
    }

    /// The folder itself.
    fn root(&self) -> Item {
        let kept = self
            .storage
            .contents()
            .state(Path::new(""))
            .map(|state| state.kept);
        Item {
            id: message::ROOT.to_owned(),
            parent: message::ROOT.to_owned(),
            name: String::new(),
            folder: true,
            size: 0,
            modified: wire(Timestamp::default()),
            version: String::new(),
            kept: kept == Some(Kept::Chosen),
        }
    }

    /// Answers a question of the extension that came on the connection with the number `connection`. **This blocks** for
    /// everything but a download, for which `reply` is called later. `file` is what came along.
    pub fn ask(self: &Arc<Self>, connection: u64, asked: Asked, file: Option<File>, reply: &Reply) {
        let answer = match asked.ask {
            Ask::Fetch { id, finder: _ } => return self.fetch((connection, asked.n), &id, reply),
            Ask::Finished { fetch, copied } => return self.finished((connection, fetch), copied),
            Ask::Materialized {
                list,
                part,
                of,
                ids,
            } => self.materialized(connection, (list, part, of), &ids),
            Ask::Imported => self.imported(),
            Ask::Item { id } => self.describe(&id),
            Ask::List { folder, page } => self.list(&folder, page.as_deref()),
            Ask::Anchor => self.anchor(),
            Ask::Changes { anchor } => {
                let answer = self.changes(&anchor);
                let is_end = matches!(
                    &answer,
                    Ok(Tell::Changes { updated, deleted, more: false, .. })
                        if !(updated.is_empty() && deleted.is_empty())
                );
                reply(answer.unwrap_or_else(Tell::from), None);
                if is_end {
                    // Only its next question says that it has these. Until then nothing in them can be deleted.
                    self.outside.signal();
                }
                return;
            }
            Ask::Create { new, may_exist } => self.create(&new, may_exist, file.as_ref()),
            Ask::Modify {
                id,
                base,
                name,
                parent,
                modified,
                contents,
            } => {
                let file = if contents { Some(file) } else { None };
                self.modify(&id, &base, (name, parent), (modified, file))
            }
            Ask::Delete {
                id,
                base,
                recursive,
            } => self.delete(&id, &base, recursive),
        };
        reply(answer.unwrap_or_else(Tell::from), None);
    }

    fn describe(&self, id: &str) -> Answer {
        let item = if id == message::ROOT {
            self.root()
        } else {
            let known = self.known(id)?;
            self.item(&known)
        };
        Ok(Tell::Item { item, fetch: false })
    }

    fn list(&self, folder: &str, page: Option<&str>) -> Answer {
        let folder = self.number(folder)?;
        if folder != ROOT && held(&self.index).get(folder)?.is_none() {
            return Err(Refusal::NoSuchItem.into());
        }
        let after = page
            .map_or(Ok(ROOT), str::parse)
            .map_err(|_| Refusal::Later)?;
        let items = held(&self.index).list(folder, after, PAGE)?;
        let next = items.last().filter(|_| items.len() == PAGE);
        Ok(Tell::Page {
            next: next.map(|last| last.id.to_string()),
            items: items.iter().map(|item| self.item(item)).collect(),
        })
    }

    fn anchor_of(&self, change: i64) -> String {
        format!("{}:{change}", held(&self.index).epoch())
    }

    fn anchor(&self) -> Answer {
        let last = held(&self.index).last()?;
        Ok(Tell::Anchor {
            anchor: self.anchor_of(last),
        })
    }

    fn changes(&self, anchor: &str) -> Answer {
        let parts = anchor.split_once(':');
        let since = parts.and_then(|(epoch, since)| Some((epoch, since.parse::<i64>().ok()?)));
        let last = held(&self.index).last()?;
        let since = match since {
            Some((epoch, since)) if epoch == held(&self.index).epoch() && since <= last => since,
            _ => return Err(self.import_again()),
        };
        let changes = held(&self.index).changes(since, PAGE)?;
        Ok(Tell::Changes {
            updated: changes.updated.iter().map(|item| self.item(item)).collect(),
            deleted: changes.deleted.iter().map(|id| self.id(*id)).collect(),
            anchor: self.anchor_of(changes.upto),
            more: changes.more,
        })
    }

    // Contents for the system.

    fn fetch(self: &Arc<Self>, asker: (u64, u64), id: &str, reply: &Reply) {
        let failed = |no: No| reply(no.into(), None);
        let (connection, n) = asker;
        let (known, path) = match self.known(id).and_then(|known| {
            let path = self.path(known.id)?;
            Ok((known, path))
        }) {
            Ok(found) => found,
            Err(no) => return failed(no),
        };
        match self.hand_over(asker, &known, &path, reply) {
            Ok(true) => return,
            Ok(false) => {}
            Err(no) => return failed(no),
        }
        let Ok(place) = relative(&path) else {
            return failed(Refusal::Later.into());
        };
        let progress = {
            let reply = Arc::clone(reply);
            Box::new(move |written, size| reply(Tell::Progress { written, size }, None))
        };
        let is_over = Arc::new(AtomicBool::new(false));
        let then = {
            let (this, reply, is_over) =
                (Arc::clone(self), Arc::clone(reply), Arc::clone(&is_over));
            move |came: Result<(), NoContent>| {
                is_over.store(true, Ordering::SeqCst);
                // Whoever calls must not wait, and this looks at the disk.
                std::thread::spawn(move || this.came(asker, (&known, &path), came, &reply));
            }
        };
        if let Some(waiting) = self.storage.bring(&place, Some(progress), Box::new(then)) {
            let mut asks = held(&self.asks);
            if asks.is_over(connection, n) {
                drop(asks);
                waiting.leave();
            } else if !is_over.load(Ordering::SeqCst) {
                asks.waits.insert(n, waiting);
            }
        }
    }

    /// What was waited for is here, or will not come.
    fn came(
        &self,
        asker: (u64, u64),
        (known, path): (&Known, &Path),
        came: Result<(), NoContent>,
        reply: &Reply,
    ) {
        {
            let mut asks = held(&self.asks);
            if asks.connection == asker.0 {
                asks.waits.remove(&asker.1);
            }
        }
        let given = came
            .map_err(|why| No::from(refusal(why)))
            .and_then(|()| self.hand_over(asker, known, path, reply));
        match given {
            Ok(true) => {}
            // It was here, and its space was given back at once.
            Ok(false) => reply(No::from(Refusal::Later).into(), None),
            Err(no) => {
                if no.why == Refusal::Offline {
                    self.is_offline.store(true, Ordering::SeqCst);
                }
                reply(no.into(), None);
            }
        }
    }

    /// Gives the content of a file that is here to the extension; `false` when it is not. Until it says that it has
    /// it, the engine leaves the bytes alone.
    fn hand_over(
        &self,
        (connection, n): (u64, u64),
        known: &Known,
        path: &Path,
        reply: &Reply,
    ) -> Answer<bool> {
        let open = || files::open(self.storage.root(), &relative(path)?, false);
        let file = match open() {
            // The engine moved it a moment ago. It is never "no such item" before a look said so.
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(Refusal::Later.into());
            }
            opened => opened?,
        };
        let inode = Seen::of_file(&file)?.key.inode;
        match mark::read(&file)? {
            Marked::OnlineOnly(_) => return Ok(false),
            Marked::Damaged => return Err(Refusal::CannotSync.into()),
            Marked::No => {}
        }
        let in_use = self.storage.reading(inode).ok_or(Refusal::Later)?;
        // Now that it stays: what is it?
        let facts = self.facts_of(path, &file, None)?.ok_or(Refusal::Later)?;
        if facts.online {
            return Ok(false);
        }
        let item = self.item_with(known, &facts);
        {
            let mut asks = held(&self.asks);
            if asks.is_over(connection, n) {
                return Err(Refusal::Stopped.into());
            }
            asks.copies.insert(n, (in_use, known.id));
        }
        reply(Tell::Content { item }, Some(file));
        Ok(true)
    }

    fn finished(&self, (connection, n): (u64, u64), is_copied: bool) {
        let (waiting, copy) = {
            let mut asks = held(&self.asks);
            if asks.connection != connection {
                return;
            }
            let found = (asks.waits.remove(&n), asks.copies.remove(&n));
            if found.0.is_none() && found.1.is_none() {
                // Its answer is just being made, or not begun.
                asks.over.insert(n);
            }
            found
        };
        if let Some(waiting) = waiting {
            waiting.leave();
        }
        if let Some((_in_use, id)) = copy
            && is_copied
        {
            self.has_copy(id);
        }
    }

    fn has_copy(&self, id: i64) {
        held(&self.recent).insert(id, Instant::now());
        if let Err(error) = held(&self.index).copied(id, true) {
            // Then its space is not given back before a list says that it has none.
            tracing::warn!(%error, "that macOS has a content cannot be written down");
        }
    }

    /// The system says of which items it has the content. What is not in the whole list any more was given up: by the
    /// user ("Remove Download"), or because the disk got full.
    fn materialized(
        &self,
        connection: u64,
        (list, part, of): (u64, u32, u32),
        ids: &[String],
    ) -> Answer {
        let mut numbers = HashSet::new();
        for id in ids {
            match self.whose(id) {
                Whose::Ours(id) => drop(numbers.insert(id)),
                Whose::Older => return Err(self.import_again()),
                // Of something we will be told of.
                Whose::Foreign => {}
            }
        }
        // Held to the end: a newer list must not be overtaken by this one.
        let mut listed = held(&self.listed);
        if held(&self.asks).connection != connection || list < listed.list || part >= of {
            return Ok(Tell::Done);
        }
        if list > listed.list {
            *listed = Listed {
                list,
                of,
                ..Listed::default()
            };
        }
        if of != listed.of {
            return Ok(Tell::Done);
        }
        listed.parts.insert(part);
        listed.ids.extend(numbers);
        if listed.parts.len() < of as usize {
            return Ok(Tell::Done);
        }
        listed.of = 0;
        let has = std::mem::take(&mut listed.ids);
        if held(&self.index).is_importing()? {
            return Ok(Tell::Done);
        }
        held(&self.recent).retain(|_, when| when.elapsed() < SETTLING);
        let mut freed = Vec::new();
        {
            let index = held(&self.index);
            let before = index.all_copied()?;
            let recent = held(&self.recent);
            for item in &before {
                if has.contains(&item.id) || recent.contains_key(&item.id) {
                    continue;
                }
                index.copied(item.id, false)?;
                // A folder is in the list while it was looked into. Its files each count for themselves.
                if !item.facts.folder
                    && !item.facts.online
                    && !item.facts.kept
                    && let Some(path) = index.path(item.id)?
                {
                    freed.push(path);
                }
            }
            let before: HashSet<i64> = before.iter().map(|item| item.id).collect();
            for id in has.difference(&before).filter(|id| **id != ROOT) {
                index.copied(*id, true)?;
            }
        }
        if !freed.is_empty() {
            (self.freed)(freed);
        }
        Ok(Tell::Done)
    }

    /// The system has offered all it has.
    fn imported(&self) -> Answer {
        held(&self.index).set_importing(false)?;
        Ok(Tell::Done)
    }

    // What programs did.

    /// Takes the content that came along, on the disk and with its time. On APFS it is a clone and takes no space.
    fn receive(&self, from: &File, modified: Option<Time>) -> Answer<Received<'_>> {
        let name = Storage::name_for_new();
        let size = from.metadata()?.len();
        let file = self.copy(from, &name, size).inspect_err(|_| {
            // Half of it is of no use; there may be nothing.
            let _ = self.storage.forget(&name);
        })?;
        self.received(name, file, size, modified)
    }

    /// The same for an empty file, of which nothing comes along.
    fn receive_nothing(&self, modified: Option<Time>) -> Answer<Received<'_>> {
        let name = Storage::name_for_new();
        let file = self.make(&name)?;
        self.received(name, file, 0, modified)
    }

    fn received(
        &self,
        name: String,
        file: File,
        size: u64,
        modified: Option<Time>,
    ) -> Answer<Received<'_>> {
        let received = Received {
            storage: &self.storage,
            name,
            file,
        };
        mark::strip(&received.file)?;
        let modified = modified.and_then(|time| Timestamp::new(time.s, time.n));
        let modified = modified.unwrap_or_else(|| {
            let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
            let now = now.unwrap_or_default();
            let seconds = i64::try_from(now.as_secs()).unwrap_or_default();
            Timestamp::new(seconds, now.subsec_nanos()).unwrap_or_default()
        });
        files::date(&received.file, modified)?;
        received.file.sync_all()?;
        if received.file.metadata()?.len() != size {
            return Err(Refusal::Later.into());
        }
        Ok(received)
    }

    fn make(&self, name: &str) -> io::Result<File> {
        let how = OFlags::RDWR | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let mode = Mode::from_raw_mode(0o600);
        let file = File::from(rustix::fs::openat(self.storage.aside(), name, how, mode)?);
        file.set_permissions(std::fs::Permissions::from_mode(0o644))?;
        Ok(file)
    }

    fn copy(&self, from: &File, name: &str, size: u64) -> io::Result<File> {
        #[cfg(target_os = "macos")]
        {
            let aside = self.storage.aside();
            let clone = || -> io::Result<File> {
                let how = rustix::fs::CloneFlags::NOOWNERCOPY;
                rustix::fs::fclonefileat(from, aside, name, how)?;
                // A file that is "Locked" in Finder makes a clone that is, which nobody could give its name.
                files::clear_flags(&self.storage.aside_path().join(name))?;
                let how = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
                let file = File::from(rustix::fs::openat(aside, name, how, Mode::empty())?);
                // Whether a program may write to it is not what the content says.
                let mode = file.metadata()?.permissions().mode();
                file.set_permissions(std::fs::Permissions::from_mode(mode & 0o777 | 0o600))?;
                Ok(file)
            };
            match clone() {
                Ok(file) => return Ok(file),
                // A disk that can't, or a file that is locked: its bytes are copied.
                Err(error) => {
                    tracing::debug!(%error, "a content is copied, not cloned");
                    let _ = self.storage.forget(name);
                }
            }
        }
        let file = self.make(name)?;
        let mut buffer = vec![0; 256 * 1024];
        let mut at = 0;
        loop {
            let read = from.read_at(&mut buffer, at)?;
            if read == 0 {
                break;
            }
            file.write_all_at(&buffer[..read], at)?;
            at += read as u64;
        }
        if at == size {
            Ok(file)
        } else {
            Err(io::ErrorKind::UnexpectedEof.into())
        }
    }

    /// Writes down what an item is after something was done for the system, which knows it.
    fn record(
        &self,
        id: Option<i64>,
        (parent, name): (i64, &str),
        path: &Path,
        copied: bool,
    ) -> Answer<Known> {
        let seen = files::look(self.storage.root(), &relative(path)?)?.ok_or(Refusal::Later)?;
        let facts = self.facts(self.storage.root(), path, &seen, None)?;
        let facts = facts.ok_or(Refusal::Later)?;
        let known = held(&self.index).done(id, (parent, name), &facts, copied)?;
        if copied {
            held(&self.recent).insert(known.id, Instant::now());
        }
        Ok(known)
    }

    /// The item that is on the disk as `seen` in the folder `parent`, looked for in the whole folder if it is new.
    fn occupant(&self, parent: i64, seen: &Seen) -> Answer<Known> {
        let find = || held(&self.index).with_key(parent, seen.key);
        if let Some(known) = find()? {
            return Ok(known);
        }
        self.take_in()?;
        find()?.ok_or_else(|| Refusal::Later.into())
    }

    fn create(&self, new: &New, may_exist: bool, file: Option<&File>) -> Answer {
        if may_exist {
            // The system goes through all it has, also when nobody here asked for that.
            held(&self.index).set_importing(true)?;
        }
        if LEFT_OUT.contains(&new.name.as_str()) {
            return Err(Refusal::LeftOut.into());
        }
        let parent = self.number(&new.parent)?;
        if new.kind == message::Kind::Other {
            // It is nowhere but there, which has to be known before that folder goes.
            held(&self.index).leave_out(parent, &new.name)?;
            return Err(Refusal::LeftOut.into());
        }
        let given = Name::composed(&new.name);
        let name = Name::from_remote(&given).map_err(|_| Refusal::CannotSync)?;
        let received = match (file, new.contents) {
            (Some(file), true) => Some(self.receive(file, new.modified)?),
            // It should be here and is not.
            (None, true) => return Err(Refusal::Later.into()),
            (_, false) if new.empty && new.kind == message::Kind::File => {
                Some(self.receive_nothing(new.modified)?)
            }
            (_, false) => None,
        };
        let _turn = held(&self.turn);
        let above = self.folder_path(parent)?;
        let path = above.join(&given);
        let folder = files::folder(self.storage.root(), &relative(&above)?)?;
        let is_folder = new.kind == message::Kind::Folder;
        let there = files::look(self.storage.root(), &relative(&path)?)?;
        let Some(there) = there else {
            if is_folder {
                rustix::fs::mkdirat(&folder, name.as_os_str(), Mode::from_raw_mode(0o755))
                    .map_err(io::Error::from)?;
            } else if let Some(received) = &received {
                match files::rename_new(received.at(), At(&folder, name.as_os_str())) {
                    // The engine was faster. The system asks again, and finds it.
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                        return Err(Refusal::Later.into());
                    }
                    placed => placed?,
                }
            } else if may_exist {
                // A file without its content that nothing here stands for: there is nothing to keep.
                return Ok(Tell::Done);
            } else {
                // Never an empty file in the place of one whose content was not sent.
                return Err(Refusal::CannotSync.into());
            }
            files::sync(&folder)?;
            let known = self.record(None, (parent, &given), &path, received.is_some())?;
            let item = self.item(&known);
            return Ok(Tell::Item { item, fetch: false });
        };
        if there.kind == Kind::Other {
            // A link of the user's own is there, which is never shown: only another name helps.
            tracing::info!(
                "something new has the name of a link that is not synced, and waits for another one"
            );
            return Err(Refusal::CannotSync.into());
        }
        let known = self.occupant(parent, &there)?;
        // The same thing once more, after a crash or a loss: it is the one that is here.
        let is_it = match (there.kind, &received) {
            (Kind::Folder, _) => is_folder,
            (Kind::File, None) => !is_folder && may_exist,
            (Kind::File, Some(received)) => self.is_here(&path, &received.file),
            (Kind::Other, _) => false,
        };
        if !is_it {
            let item = Some(Box::new(self.item(&known)));
            return Err(No {
                why: Refusal::Taken,
                item,
            });
        }
        let place = (known.parent, known.name.as_str());
        let known = self.record(Some(known.id), place, &path, received.is_some())?;
        let item = self.item(&known);
        Ok(Tell::Item { item, fetch: false })
    }

    #[allow(
        clippy::option_option,
        reason = "a content that should be there and is not is an error"
    )]
    fn modify(
        &self,
        id: &str,
        base: &str,
        (name, parent): (Option<String>, Option<String>),
        (modified, file): (Option<Time>, Option<Option<File>>),
    ) -> Answer {
        let id = self.number(id)?;
        let name = name.map(|name| Name::composed(&name));
        let mut parent = parent.map(|parent| self.number(&parent)).transpose()?;
        let received = match &file {
            Some(Some(file)) => Some(self.receive(file, modified)?),
            Some(None) => return Err(Refusal::Later.into()),
            None => None,
        };
        let _turn = held(&self.turn);
        let ever = held(&self.index).ever(id)?;
        // To a content nobody ever says that its item is gone: the system would take the user's edit away with it.
        let (mut known, received) = match (ever, received) {
            (Some((known, false)), received) => (known, received),
            (Some((known, true)), Some(received)) => {
                return self.revive(&known, (name, parent), &received);
            }
            // The system knows that it is gone, and makes a new item of the edit.
            (None, Some(_)) => return Err(Refusal::Later.into()),
            (_, None) => return Err(Refusal::NoSuchItem.into()),
        };
        // The same name taken apart is no new one: how the drive spells it stays.
        let name = name.filter(|name| *name != Name::composed(&known.name));
        if received.is_some()
            && let Some(to) = parent
            && held(&self.index).path(to)?.is_none()
        {
            // The edit is kept where the file is.
            parent = None;
        }
        // The place first: with the content written and the place refused, the content would come once more, made
        // from a version that is no more.
        let place = (
            parent.unwrap_or(known.parent),
            name.unwrap_or_else(|| known.name.clone()),
        );
        if place != (known.parent, known.name.clone()) {
            known = self.move_to(known, place.0, &place.1)?;
        }
        match received {
            Some(_) if known.facts.folder => Err(Refusal::CannotSync.into()),
            Some(received) => self.put(&known, base, received),
            None => Ok(Tell::Item {
                item: self.item(&known),
                fetch: false,
            }),
        }
    }

    fn move_to(&self, known: Known, parent: i64, name: &str) -> Answer<Known> {
        let checked = Name::from_remote(name).map_err(|_| Refusal::CannotSync)?;
        let mut above = parent;
        while above != ROOT {
            if above == known.id {
                // The drive moved the one, and the user the other: what is here stays.
                return Ok(known);
            }
            let folder = held(&self.index).get(above)?;
            above = folder.ok_or(Refusal::NoSuchFolder)?.parent;
        }
        let (from, folder) = (self.path(known.id)?, self.folder_path(parent)?);
        let to = folder.join(name);
        let root = self.storage.root();
        let (Some(old), Some(old_name)) = (from.parent(), from.file_name()) else {
            return Err(Refusal::Later.into());
        };
        let old = files::folder(root, &relative(old)?)?;
        let new = files::folder(root, &relative(&folder)?)?;
        match files::rename_new(At(&old, old_name), At(&new, checked.as_os_str())) {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                let there = files::look(root, &relative(&to)?)?.ok_or(Refusal::Later)?;
                if there.kind == Kind::Other {
                    return Err(Refusal::CannotSync.into());
                }
                let item = Some(Box::new(self.item(&self.occupant(parent, &there)?)));
                return Err(No {
                    why: Refusal::Taken,
                    item,
                });
            }
            done => done?,
        }
        files::sync(&new)?;
        files::sync(&old)?;
        self.record(Some(known.id), (parent, name), &to, false)
    }

    /// Gives an item that was deleted on the drive or here its place again, with the content its user wrote meanwhile. An
    /// edit outlives a deletion. When the folder is gone too, it goes into the nearest one that is there.
    fn revive(
        &self,
        known: &Known,
        (name, parent): (Option<String>, Option<i64>),
        received: &Received<'_>,
    ) -> Answer {
        if known.facts.folder {
            return Err(Refusal::CannotSync.into());
        }
        let wanted = name.unwrap_or_else(|| known.name.clone());
        Name::from_remote(&wanted).map_err(|_| Refusal::CannotSync)?;
        let (parent, above) = self.nearest(parent.unwrap_or(known.parent))?;
        let folder = files::folder(self.storage.root(), &relative(&above)?)?;
        for number in 0..=100 {
            let name = match number {
                0 => wanted.clone(),
                number => copy_name(&wanted, &self.device, number),
            };
            let path = above.join(&name);
            match files::rename_new(received.at(), At(&folder, name.as_ref())) {
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    if !self.is_here(&path, &received.file) {
                        continue;
                    }
                    // It is there from the last time, when the answer got lost, and may have been seen as a new item.
                    let seen = files::look(self.storage.root(), &relative(&path)?)?;
                    let seen = seen.ok_or(Refusal::Later)?;
                    let other = held(&self.index).with_key(parent, seen.key)?;
                    if let Some(other) = other.filter(|other| other.id != known.id) {
                        held(&self.index).deleted(other.id)?;
                    }
                }
                placed => {
                    placed?;
                    files::sync(&folder)?;
                }
            }
            tracing::info!("a file was deleted and edited; the edit is kept");
            let known = self.record(Some(known.id), (parent, &name), &path, true)?;
            self.outside.signal();
            return Ok(Tell::Item {
                item: self.item(&known),
                fetch: false,
            });
        }
        Err(Refusal::Later.into())
    }

    /// The folder `id`, or the nearest one above it that is there.
    fn nearest(&self, id: i64) -> Answer<(i64, PathBuf)> {
        let mut at = id;
        // No folder can be in itself; this ends in any case.
        for _ in 0..4096 {
            if at == ROOT {
                break;
            }
            let path = held(&self.index).path(at)?;
            if let Some(path) = path
                && files::look(self.storage.root(), &relative(&path)?)?
                    .is_some_and(|seen| seen.kind == Kind::Folder)
            {
                return Ok((at, path));
            }
            let ever = held(&self.index).ever(at)?;
            at = ever.map_or(ROOT, |(folder, _)| folder.parent);
        }
        Ok((ROOT, PathBuf::new()))
    }

    /// Whether the file at `path` is here and has this very content.
    fn is_here(&self, path: &Path, content: &File) -> bool {
        let file = relative(path).and_then(|path| files::open(self.storage.root(), &path, false));
        file.is_ok_and(|file| {
            matches!(mark::read(&file), Ok(Marked::No))
                && is_same_content(&file, content).unwrap_or(false)
        })
    }

    /// Puts a program's content in the place of the one it was made from, the version `base`. When another one is
    /// there by now, both are kept.
    fn put(&self, known: &Known, base: &str, mut received: Received<'_>) -> Answer {
        let path = self.path(known.id)?;
        let place = relative(&path)?;
        let (above, name) = place.split().ok_or(Refusal::CannotSync)?;
        let root = self.storage.root();
        let folder = files::folder(root, &above)?;
        let at = At(&folder, name.as_os_str());
        let done = |this: &Self| -> Answer {
            files::sync(&folder)?;
            let place = (known.parent, known.name.as_str());
            let known = this.record(Some(known.id), place, &path, true)?;
            let item = this.item(&known);
            Ok(Tell::Item { item, fetch: false })
        };
        let Some(seen) = files::look(root, &place)? else {
            // It was deleted here a moment ago. An edit outlives that.
            files::rename_new(received.at(), at)?;
            return done(self);
        };
        let _in_use = self.storage.editing(seen.key.inode).ok_or(Refusal::Later)?;
        let file = files::open(root, &place, false)?;
        let seen = Seen::of_file(&file)?;
        let marked = mark::read(&file)?;
        if marked == Marked::No && is_same_content(&file, &received.file)? {
            // It was done already, and the answer got lost.
            return done(self);
        }
        if mark::version(&file, &seen)?.as_deref() != Some(base) {
            return self.keep_both(known, (&folder, &path), &received);
        }
        // In a moment something may lie under this name that is not the edit, and a crash must not have it deleted.
        let old = Storage::name_for_old(&known.name);
        files::rename_new(received.at(), At(self.storage.aside(), old.as_ref()))?;
        received.name = old;
        if let Marked::OnlineOnly(shows) = &marked {
            // The base is told before the mark goes (§7, rule 15).
            let cutting = self.storage.contents().cutting(seen.key, &shows.mark);
            cutting.map_err(|why| No::from(refusal(why)))?;
        }
        let was_cut = |is_done| {
            if matches!(marked, Marked::OnlineOnly(_)) {
                self.storage.contents().was_cut(seen.key, is_done);
            }
        };
        let exchanged = files::exchange(received.at(), at).map(|()| {
            let old = rustix::fs::openat(
                self.storage.aside(),
                received.name.as_str(),
                OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
                Mode::empty(),
            );
            let old = old.map_err(io::Error::from).and_then(|old| Seen::of_file(&File::from(old)));
            if old.is_ok_and(|old| old.is_as(&seen)) {
                return true;
            }
            // The engine put a new version there in the last moment. It goes back; should that fail, the two have
            // changed places, and it is the other one that gets a name of its own below. Both are kept either way.
            if let Err(error) = files::exchange(received.at(), at) {
                tracing::warn!(%error, "an edit stays in the place of a newer version, which is kept beside it");
            }
            false
        });
        was_cut(matches!(exchanged, Ok(true)));
        if exchanged? {
            // What is aside now is what the edit was made from, and goes.
            done(self)
        } else {
            self.keep_both(known, (&folder, &path), &received)
        }
    }

    /// The program's content gets a name of its own beside the version that is here.
    fn keep_both(
        &self,
        known: &Known,
        (folder, path): (&std::os::fd::OwnedFd, &Path),
        received: &Received<'_>,
    ) -> Answer {
        let mut is_new = None;
        for number in 1..=100 {
            let name = copy_name(&known.name, &self.device, number);
            match files::rename_new(received.at(), At(folder, name.as_ref())) {
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    // It may be there from the last time, if the answer got lost then.
                    if self.is_here(&path.with_file_name(&name), &received.file) {
                        is_new = Some(false);
                        break;
                    }
                }
                kept => {
                    kept?;
                    files::sync(folder)?;
                    is_new = Some(true);
                    break;
                }
            }
        }
        if is_new.ok_or(Refusal::Later)? {
            tracing::info!("a file was changed here and on the drive; both versions are kept");
            // The system does not know the second one yet.
            self.take_in()?;
        }
        let place = (known.parent, known.name.as_str());
        let now = match self.record(Some(known.id), place, path, false) {
            Ok(now) => now,
            // The other version is safe. What is here cannot be told now, and is with the next look.
            Err(_) => known.clone(),
        };
        held(&self.index).copied(now.id, false)?;
        let item = self.item(&now);
        Ok(Tell::Item { item, fetch: true })
    }

    fn delete(&self, id: &str, base: &str, recursive: bool) -> Answer {
        let _turn = held(&self.turn);
        let known = match self.whose(id) {
            Whose::Ours(id) => held(&self.index).get(id)?,
            Whose::Older => return Err(self.import_again()),
            // It never came to us.
            Whose::Foreign => None,
        };
        let Some(known) = known else {
            // It is gone already.
            return Ok(Tell::Done);
        };
        let path = self.path(known.id)?;
        let place = relative(&path)?;
        let root = self.storage.root();
        let Some(seen) = files::look(root, &place)? else {
            held(&self.index).deleted(known.id)?;
            return Ok(Tell::Done);
        };
        let stays = |why| {
            let item = Some(Box::new(self.item(&known)));
            Err(No { why, item })
        };
        let told = held(&self.index).told()?;
        let mut in_use = None;
        if seen.kind == Kind::Folder {
            let is_empty = std::fs::read_dir(root.join(&path))?.next().is_none();
            if !recursive && !is_empty {
                return stays(Refusal::NotEmpty);
            }
            match self.below(root, known.id, &path)? {
                Below::Others => {
                    tracing::info!(
                        "a folder stays as it holds a link or a special file, which only this computer has"
                    );
                    return stays(Refusal::HoldsOthers);
                }
                // With something in it that the system has not been told of, its user did not see what goes.
                Below::News => {
                    self.outside.signal();
                    return stays(Refusal::NotDeleted);
                }
                Below::Known if held(&self.index).news_in(known.id)? > told => {
                    self.outside.signal();
                    return stays(Refusal::NotDeleted);
                }
                Below::Known => {}
            }
        } else {
            in_use = Some(self.storage.editing(seen.key.inode).ok_or(Refusal::Later)?);
            let file = files::open(root, &place, false)?;
            let version = mark::version(&file, &Seen::of_file(&file)?)?;
            // Without a base the system never had a version of it.
            if version.as_deref() != Some(base) {
                self.outside.signal();
                return stays(Refusal::NotDeleted);
            }
        }
        let (above, name) = place.split().ok_or(Refusal::CannotSync)?;
        let folder = files::folder(root, &above)?;
        let aside = Storage::name_for_old(&known.name);
        let away = At(self.storage.aside(), aside.as_ref());
        files::rename_new(At(&folder, name.as_os_str()), away)?;
        // Once more, now that nobody finds it: the engine can have put something into it, or in its place, since.
        let is_it = || -> Answer<bool> {
            let moved = rustix::fs::statat(away.0, away.1, AtFlags::SYMLINK_NOFOLLOW)
                .map_err(io::Error::from)?;
            if moved.st_ino != seen.key.inode {
                return Ok(false);
            }
            let (beside, aside) = (self.storage.aside_path(), Path::new(&aside));
            if seen.kind == Kind::Folder {
                return Ok(self.below(beside, known.id, aside)? == Below::Known);
            }
            let file = files::open(beside, &relative(aside)?, false)?;
            Ok(mark::version(&file, &Seen::of_file(&file)?)?.as_deref() == Some(base))
        };
        let is_it = is_it();
        if !matches!(is_it, Ok(true)) {
            self.put_back(away, &folder, &known.name)?;
            files::sync(&folder)?;
            self.outside.signal();
            return is_it.and_then(|_| stays(Refusal::NotDeleted));
        }
        files::sync(&folder)?;
        drop(in_use);
        held(&self.index).deleted(known.id)?;
        if let Err(error) = self.storage.forget(&aside) {
            tracing::warn!(%error, "what was deleted takes its space until the next start");
        }
        Ok(Tell::Done)
    }

    /// Gives what was taken out of the files its name again, or one beside it if somebody took that. Should nothing help
    /// it goes to the trash at the next start.
    fn put_back(&self, away: At<'_>, folder: &std::os::fd::OwnedFd, name: &str) -> io::Result<()> {
        for number in 0..=100 {
            let name = match number {
                0 => name.to_owned(),
                number => copy_name(name, &self.device, number),
            };
            match files::rename_new(away, At(folder, name.as_ref())) {
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                done => return done,
            }
        }
        Err(io::ErrorKind::AlreadyExists.into())
    }

    /// Whether everything in a folder is as the index has it, and so as the system was or will be told. The folder is at
    /// `path` in `base`.
    fn below(&self, base: &Path, folder: i64, path: &Path) -> Answer<Below> {
        let mut folders = vec![(folder, path.to_owned())];
        let mut has_others = false;
        while let Some((folder, path)) = folders.pop() {
            for entry in std::fs::read_dir(base.join(&path))? {
                let entry = entry?;
                let name = entry.file_name();
                if is_left_out(&name) {
                    continue;
                }
                let seen = Seen::of(&entry.metadata()?);
                if Name::from_disk(&name).is_ok_and(|name| name.is_ours()) {
                    // The engine is just writing something there.
                    return Ok(Below::News);
                }
                let known = match name.to_str() {
                    Some(name) => held(&self.index).at(folder, name)?,
                    None => None,
                };
                match (known, seen.kind) {
                    // It was never shown, so nobody can have meant it; and it is nothing the drive has.
                    (_, Kind::Other) => has_others = true,
                    (Some(known), Kind::Folder) if known.facts.folder => {
                        folders.push((known.id, path.join(&name)));
                    }
                    (Some(known), Kind::File) if known.facts.key == seen.key => {
                        // Fetching a file moves its times, and changes no version.
                        let path = path.join(&name);
                        let now = self.facts(base, &path, &seen, Some(&known.facts))?;
                        if now.is_none_or(|now| now.version != known.facts.version) {
                            return Ok(Below::News);
                        }
                    }
                    _ => return Ok(Below::News),
                }
            }
        }
        Ok(if has_others {
            Below::Others
        } else {
            Below::Known
        })
    }
}

/// Has the system give up its copy of the file at `path`, for the engine, which holds it.
fn give_up(view: &Weak<View>, path: &Path) -> Result<(), NotDone> {
    let Some(view) = view.upgrade() else {
        return Err(NotDone::InUse);
    };
    let known = held(&view.index).find(path);
    let known = match known {
        Ok(Some(known)) => known,
        // Not shown yet, or not known: a moment later it is.
        Ok(None) => return Err(NotDone::InUse),
        Err(error) => {
            tracing::warn!(%error, "whether macOS has a copy of a file is not known");
            return Err(NotDone::InUse);
        }
    };
    if !known.copied {
        return Ok(());
    }
    let id = view.id(known.id);
    view.outside
        .evict(&id)
        .map_err(|NotEvicted| NotDone::InUse)?;
    held(&view.recent).remove(&known.id);
    if let Err(error) = held(&view.index).copied(known.id, false) {
        // It is asked to give up a copy it does not have, next time.
        tracing::warn!(%error, "that macOS gave up a file cannot be written down");
    }
    Ok(())
}
