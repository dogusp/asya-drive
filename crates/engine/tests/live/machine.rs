//! A computer of its own: a sync folder, a trash, a state database, the change feed as the daemon
//! reads it, and the engine.

use std::{
    collections::{BTreeSet, HashSet},
    ffi::OsStr,
    fmt::Write as _,
    fs, io,
    os::unix::fs::{DirBuilderExt as _, MetadataExt as _},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use asya_drive_engine::{
    Conflict, Database, Done, Engine, Group, Issue, KeepAnswer, Limits, Settings, State, Trash,
    View, conflicts, keep_version,
};
use asya_drive_local::Places;
use asya_drive_state::{
    AccountKey, DeltaLink, DeltaPage, DriveKey, Error as StateError, Failure, ItemId, ItemKind,
    Keep, Recovery, Relisting, RemoteItem, RootKey, Store,
};
use tempfile::TempDir;

use crate::{
    bench::{Bench, Node, Tree},
    cloud::{Cloud, Live, ensure, told},
};

/// How long anything may take, a busy service and a slow change feed included.
pub(crate) const LIMIT: Duration = Duration::from_secs(5 * 60);
/// The same where a folder with files leaves. A drive may give the hash of a file late, and the engine waits at least
/// 10 minutes for it before it says so.
pub(crate) const FOR_HASHES: Duration = Duration::from_secs(15 * 60);
/// How often the change feed is read while something is waited for.
pub(crate) const FEED: Duration = Duration::from_secs(5);
/// The same when the engine says that the drive has news.
const FEED_WANTED: Duration = Duration::from_secs(1);
/// How long a drive may go on listing what it had, once a change was answered.
const LISTED: Duration = Duration::from_secs(60);
/// More pages than the changes of a test can have.
const PAGES: usize = 200;

/// One computer. It stops its engine when it is dropped, before its folder goes: an engine that saw
/// the folder disappear could take that for deletions.
pub(crate) struct Machine<'b, C: Cloud> {
    bench: &'b Bench<C>,
    engine: Option<Engine>,
    device: &'static str,
    folder: PathBuf,
    database: Arc<Database>,
    drive: DriveKey,
    root: RootKey,
    /// The safety limits of this computer.
    pub(crate) limits: Limits,
    /// How long its engine may take until all is up to date. [`FOR_HASHES`] where a folder leaves.
    pub(crate) patience: Duration,
    /// What is expected to stay only here, by path in the run's folder.
    pub(crate) only_here: BTreeSet<String>,
    read_at: Instant,
    wanted: u64,
    /// The last: what is above is over before it goes.
    dir: TempDir,
}

impl<C: Cloud> Drop for Machine<'_, C> {
    fn drop(&mut self) {
        if let Some(engine) = self.engine.take() {
            engine.stop();
        }
    }
}

fn disk(what: &str) -> impl Fn(io::Error) -> String {
    move |error| told(what, &error)
}

#[allow(clippy::needless_pass_by_value, reason = "`map_err` hands it over")]
fn state(error: StateError) -> String {
    told("the state database", &error)
}

fn seconds() -> i64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.map_or(0, |now| i64::try_from(now.as_secs()).unwrap_or(i64::MAX))
}

impl<'b, C: Cloud> Machine<'b, C> {
    /// A computer called `device` with an empty sync folder, bound and not started.
    pub(crate) async fn new(bench: &'b Bench<C>, device: &'static str) -> Live<Self> {
        Self::with(bench, device, &[]).await
    }

    /// The same, whose sync folder has `files` already in the run's folder.
    pub(crate) async fn with(
        bench: &'b Bench<C>,
        device: &'static str,
        files: &[(&str, &[u8])],
    ) -> Live<Self> {
        let dir = bench.desk().computer()?;
        let home = dir.path().join("home");
        let path = home.join("Drive");
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&home)
            .map_err(disk("a home folder"))?;
        for (name, content) in files {
            put_file(&path.join(bench.path()).join(name), content)?;
        }
        let mut places = Places::new(&home, |_| None, OsStr::new(""));
        // Wherever Cargo's folder is.
        places.temporary.clear();
        places.refuse_memory = false;
        let checked = asya_drive_local::check(&path, &places, &[])
            .map_err(|error| told("the sync folder", &error))?;
        let bound = asya_drive_local::bind(&checked.token, &checked.found, &places, &[])
            .map_err(|error| told("the sync folder", &error))?;

        let account = AccountKey::new("0123456789abcdef0123456789abcdef")
            .map_err(|error| told("an account's key", &error))?;
        let opened = Store::open(&dir.path().join("state"), &account, None).map_err(state)?;
        let mut store = opened.store;
        let drive = store
            .add_drive(bench.cloud().id(), C::HASH)
            .map_err(state)?;
        // Always the whole drive, as the daemon binds it.
        let record = bound.record();
        let identity = asya_drive_engine::kept_identity(record.identity);
        let mark = asya_drive_engine::kept_mark(&record);
        let root = store
            .add_sync_root(drive, bench.drive().top(), bound.path(), identity, &mark)
            .map_err(state)?;
        let mut machine = Self {
            bench,
            engine: None,
            device,
            folder: bound.path().to_owned(),
            database: Arc::new(Database::new(store)),
            drive,
            root,
            limits: Limits::new(90, 50).ok_or("no safety limits")?,
            patience: LIMIT,
            only_here: BTreeSet::new(),
            read_at: Instant::now(),
            wanted: 0,
            dir,
        };
        machine.list().await?;
        Ok(machine)
    }

    /// Reads the drive's list until the run's folder is in it.
    async fn list(&mut self) -> Live {
        let began = Instant::now();
        loop {
            self.read_feed().await?;
            if self.leave_out_the_rest(&mut self.database.store())? {
                return Ok(());
            }
            ensure(began.elapsed() < LIMIT, || {
                "the change feed does not list the run's folder".to_owned()
            })?;
            tokio::time::sleep(FEED).await;
        }
    }

    /// Excludes every folder of the drive but the one of this run, as a user can. With no file beside
    /// them the engine has nothing to do with the rest of the drive. What was left out before stays so
    /// (`guard.rs` says why). `false` while the folder of this run is not in the list.
    fn leave_out_the_rest(&self, store: &mut Store) -> Live<bool> {
        let known = store.tree(self.drive).exclusions().map_err(state)?;
        let mut others: HashSet<ItemId> = known.into_iter().collect();
        let ways = [
            (self.bench.drive().top(), self.bench.home()),
            (self.bench.home(), self.bench.folder()),
        ];
        for (folder, ours) in ways {
            let inside = store.tree(self.drive).children(folder).map_err(state)?;
            if !inside.iter().any(|item| item.id == *ours) {
                return Ok(false);
            }
            for item in inside.into_iter().filter(|item| item.id != *ours) {
                match item.kind {
                    Some(ItemKind::Folder) => {
                        others.insert(item.id);
                    }
                    Some(kind) if kind.is_file() => {
                        return Err(
                            "a file lies beside the tests' folder: nothing is synced".to_owned()
                        );
                    }
                    // Never synced.
                    _ => {}
                }
            }
        }
        let others: Vec<ItemId> = others.into_iter().collect();
        store.set_exclusions(self.drive, &others).map_err(state)?;
        Ok(true)
    }

    /// Leaves out the folder at `path` of the run's folder too, as its user can.
    pub(crate) async fn leave_out(&self, path: &str) -> Live {
        let folder = self.bench.at(path).await?.id;
        self.choose(|out| out.push(folder))
    }

    /// Chooses the folder at `path` of the run's folder again. Another folder of the drive cannot be meant:
    /// it is looked for in the run's own.
    pub(crate) async fn take_in(&self, path: &str) -> Live {
        let folder = self.bench.at(path).await?.id;
        let mut was_out = false;
        self.choose(|out| {
            was_out = out.contains(&folder);
            out.retain(|id| *id != folder);
        })?;
        ensure(was_out, || format!("{path} was not left out"))
    }

    fn choose(&self, change: impl FnOnce(&mut Vec<ItemId>)) -> Live {
        {
            let mut store = self.database.store();
            let mut out = store.tree(self.drive).exclusions().map_err(state)?;
            change(&mut out);
            store.set_exclusions(self.drive, &out).map_err(state)?;
        }
        if let Some(engine) = &self.engine {
            engine.tree_changed();
        }
        Ok(())
    }

    /// Starts the engine, both ways, once the drive has proven again to be a test drive.
    pub(crate) async fn start(&mut self) -> Live {
        self.bench.drive().still_is().await?;
        self.read_feed().await?;
        let is_there = self.leave_out_the_rest(&mut self.database.store())?;
        ensure(is_there, || {
            "the run's folder is gone from the drive: nothing is synced".to_owned()
        })?;
        let trash = Trash::new(&self.home().join(".local/share"));
        let journal = self.dir.path().join("journal.db");
        let mut settings = Settings::new(journal, trash, self.device.to_owned());
        settings.two_way = true;
        settings.limits = self.limits;
        // Shorter than for a user: here nobody writes to a file for long.
        settings.open_quiet = Duration::from_secs(2);
        let engine = Engine::start(
            Arc::clone(&self.database),
            self.bench.cloud().drive(),
            (self.drive, self.root),
            settings,
            tokio::runtime::Handle::current(),
        );
        self.engine = Some(engine.map_err(|error| told("the engine", &error))?);
        self.wanted = 0;
        Ok(())
    }

    pub(crate) async fn stop(&mut self) -> Live {
        if let Some(engine) = self.engine.take() {
            let stopped = tokio::task::spawn_blocking(move || engine.stop()).await;
            stopped.map_err(|error| told("the engine", &error))?;
        }
        Ok(())
    }

    pub(crate) fn engine(&self) -> Live<&Engine> {
        let engine = self.engine.as_ref();
        engine.ok_or_else(|| "the engine is not started".to_owned())
    }

    pub(crate) fn view(&self) -> Live<Arc<View>> {
        Ok(Arc::clone(&self.engine()?.view().borrow()))
    }

    /// Reads the change feed to its end, as the daemon does.
    async fn read_feed(&mut self) -> Live {
        self.read_at = Instant::now();
        let mut has_news = false;
        for _ in 0..PAGES {
            let turn = self.database.feed_turn().await;
            let cursor = self.database.store().cursor(self.drive).map_err(state)?;
            let page = self.page(cursor.link()).await?;
            let mut store = self.database.store();
            let failure = match page {
                Err(failure) => failure,
                Ok(page) => {
                    // A feed without changes still lists the top folder.
                    has_news |= page
                        .items
                        .iter()
                        .any(|item| *item.id() != *self.bench.drive().top());
                    match store.apply_delta_page(self.drive, &cursor, &page) {
                        Ok(applied) => {
                            // Before anybody else can read this page.
                            let is_there = self.leave_out_the_rest(&mut store)?;
                            ensure(is_there || self.engine.is_none(), || {
                                "the run's folder is gone from the drive".to_owned()
                            })?;
                            has_news |= applied.missing + applied.went_with_folder > 0;
                            ensure(applied.relisting != Relisting::Later, || {
                                "the drive had to be listed in full too often".to_owned()
                            })?;
                            if applied.completed && applied.relisting == Relisting::No {
                                drop(store);
                                if has_news && let Some(engine) = &self.engine {
                                    engine.tree_changed();
                                }
                                return Ok(());
                            }
                            continue;
                        }
                        Err(StateError::InvalidPage(_)) => Failure::PageRefused,
                        Err(StateError::Endless) => Failure::LinkRefused,
                        Err(StateError::RootReplaced) => Failure::RootReplaced,
                        Err(error) => return Err(state(error)),
                    }
                }
            };
            eprintln!("the change feed could not go on: {failure:?}");
            let recovery = store.recover(self.drive, &cursor, failure).map_err(state)?;
            ensure(matches!(recovery, Recovery::Retry(_)), || {
                "the change feed cannot be read".to_owned()
            })?;
            drop(store);
            drop(turn);
        }
        Err("the change feed does not end".to_owned())
    }

    /// A page of the change feed. A request that failed is made again, as the daemon does later.
    async fn page(&self, after: Option<&DeltaLink>) -> Live<Result<DeltaPage, Failure>> {
        for wait in [FEED, FEED * 4] {
            match self.bench.cloud().page(after).await {
                Err(why) => eprintln!("asked again: {why}"),
                page => return page,
            }
            tokio::time::sleep(wait).await;
        }
        self.bench.cloud().page(after).await
    }

    async fn read_feed_when_due(&mut self, view: &View) -> Live {
        let every = if view.feed_wanted > self.wanted {
            FEED_WANTED
        } else {
            FEED
        };
        if self.read_at.elapsed() < every {
            return Ok(());
        }
        self.wanted = view.feed_wanted;
        self.read_feed().await
    }

    /// Reads the feed and waits until `right` is shown.
    pub(crate) async fn until(
        &mut self,
        what: &str,
        mut right: impl FnMut(&View) -> bool,
    ) -> Live<Arc<View>> {
        let began = Instant::now();
        let mut views = self.engine()?.view();
        loop {
            let view = Arc::clone(&views.borrow_and_update());
            if right(&view) {
                return Ok(view);
            }
            ensure(began.elapsed() < LIMIT, || {
                format!(
                    "{} never showed: {what}. {}",
                    self.device,
                    self.shown(&view)
                )
            })?;
            self.read_feed_when_due(&view).await?;
            // Until something changes, or the feed is due.
            if let Ok(Err(_)) = tokio::time::timeout(FEED_WANTED, views.changed()).await {
                return Err("the engine ended by itself".to_owned());
            }
        }
    }

    /// Reads the feed to its end, has the engine look at both sides, and waits until it says "Up to
    /// date" of a look that began after this call.
    pub(crate) async fn rest(&mut self) -> Live<Arc<View>> {
        self.read_feed().await?;
        // The first may be of a cycle that ran already.
        self.looked().await?;
        self.looked().await
    }

    async fn looked(&mut self) -> Live<Arc<View>> {
        let asked = seconds();
        let began = Instant::now();
        loop {
            self.engine()?.look();
            let mut views = self.engine()?.view();
            let is_right = |view: &Arc<View>| {
                view.state == State::UpToDate && view.last_sync.is_some_and(|at| at > asked)
            };
            // The time of a look is told in whole seconds: one in the same second does not show.
            let waited = tokio::time::timeout(FEED_WANTED * 2, views.wait_for(is_right)).await;
            match waited {
                Ok(Ok(view)) => {
                    // The engine tells it only once it has waited long enough.
                    let mut issues = view.issues.iter();
                    let lacks_hash = issues.any(|issue| issue.group == Group::NotCompared);
                    ensure(!lacks_hash, || {
                        "the drive gave no hash in time: a file could not be compared, and stays here"
                            .to_owned()
                    })?;
                    return Ok(Arc::clone(&view));
                }
                Ok(Err(_)) => return Err("the engine ended by itself".to_owned()),
                Err(_) => {}
            }
            let view = self.view()?;
            ensure(began.elapsed() < self.patience, || {
                format!("{} is not up to date: {}", self.device, self.shown(&view))
            })?;
            self.read_feed_when_due(&view).await?;
        }
    }

    /// After changes that were made here and nowhere else: once the engine says "Up to date" the
    /// drive has to have them. It is only given time to list what it already confirmed, in which the
    /// engine may not do anything more.
    pub(crate) async fn is_truly_up_to_date(&mut self, expected: &Tree) -> Live {
        let said = self.rest().await?;
        let began = Instant::now();
        loop {
            let (here, there) = (self.here()?, self.bench.there().await);
            let why = match there {
                Ok(there) => {
                    let mut why = differences("here", &here, expected);
                    why.push_str(&differences("on the drive", &there, expected));
                    (!why.is_empty()).then_some(why)
                }
                Err(why) => Some(why),
            };
            // After both were read: what the engine did until then counts, also when all is right now.
            let later = self.view()?;
            let is_idle = later.activity.len() == said.activity.len();
            match judged(is_idle, why, began.elapsed() < LISTED) {
                Judged::True => return Ok(()),
                Judged::NotYet => {}
                Judged::False(why) => {
                    return Err(format!(
                        "{} said \"Up to date\", and it was not true:\n{why}\n{}",
                        self.device,
                        self.shown(&later)
                    ));
                }
            }
            tokio::time::sleep(FEED_WANTED * 2).await;
        }
    }

    /// Waits until this computer has exactly `here` and the drive exactly `there`, for when they are not to be
    /// the same. Then nothing may be left to do: another look does nothing.
    pub(crate) async fn settles(&mut self, here: &Tree, there: &Tree) -> Live<Arc<View>> {
        let began = Instant::now();
        let did = loop {
            let did = self.rest().await?.activity.len();
            let why = match self.have(here, there).await {
                Ok(()) => break did,
                Err(why) => why,
            };
            ensure(began.elapsed() < self.patience, || {
                format!(
                    "{} is up to date, but not as it should be:\n{why}",
                    self.device
                )
            })?;
            // For the feed, which may be behind.
            tokio::time::sleep(FEED).await;
        };
        let view = self.rest().await?;
        ensure(view.activity.len() == did, || {
            format!("all was done, and then more was: {}", self.shown(&view))
        })?;
        self.have(here, there).await?;
        Ok(view)
    }

    async fn have(&self, here: &Tree, there: &Tree) -> Live {
        let mut why = differences("here", &self.here()?, here);
        why.push_str(&differences(
            "on the drive",
            &self.bench.there().await?,
            there,
        ));
        ensure(why.is_empty(), || why)
    }

    /// Reads the feed until this computer knows of `item` what `is_news` takes, with an engine or without.
    pub(crate) async fn hears(
        &mut self,
        item: &ItemId,
        is_news: impl Fn(&RemoteItem) -> bool,
    ) -> Live {
        let began = Instant::now();
        loop {
            self.read_feed().await?;
            let known = self.database.store().tree(self.drive).item(item);
            if known.map_err(state)?.is_some_and(|known| is_news(&known)) {
                return Ok(());
            }
            ensure(began.elapsed() < LIMIT, || {
                "the change feed does not bring a change of a file".to_owned()
            })?;
            tokio::time::sleep(FEED).await;
        }
    }

    /// The conflicts as they are shown to the user, the newest first. One that is there and cannot be shown is
    /// an error: ask when all is up to date.
    pub(crate) fn pairs(&self) -> Live<Vec<Conflict>> {
        let reader = self.database.store().reader().map_err(state)?;
        let all = reader.count_conflicts(self.root).map_err(state)?.all;
        let page = conflicts(&reader, self.drive, self.root, None, 10)
            .map_err(|error| told("the conflicts", &error))?;
        ensure(page.conflicts.len() as u64 == all, || {
            format!("of {all} conflicts {} are shown", page.conflicts.len())
        })?;
        Ok(page.conflicts)
    }

    /// What this computer knows of the drive's version and of the uploaded copy, if there is one.
    pub(crate) fn listed(&self, shown: &Conflict) -> Live<Vec<RemoteItem>> {
        let store = self.database.store();
        let record = store.conflict(self.root, shown.key).map_err(state)?;
        let record = record.ok_or("a conflict that was shown is over")?;
        let mut found = Vec::new();
        for id in std::iter::once(&record.item).chain(&record.twin) {
            let item = store.tree(self.drive).item(id).map_err(state)?;
            found.push(item.ok_or("a version of a conflict is not listed")?);
        }
        Ok(found)
    }

    /// The user wants `keep` of the conflict they saw as `shown`.
    pub(crate) fn keep(&self, shown: &Conflict, keep: Keep) -> Live<KeepAnswer> {
        let root = (self.drive, self.root);
        let seen = &shown.generation;
        // Nobody can take the choice back here, as the daemon's user can.
        let answer = keep_version(&self.database, root, shown.key, seen, keep, || true)
            .map_err(|error| told("the choice of a version", &error))?;
        if let Some(engine) = &self.engine {
            engine.look();
        }
        Ok(answer)
    }

    /// What the drive has in the run's folder.
    pub(crate) async fn there(&self) -> Live<Tree> {
        self.bench.there().await
    }

    /// What the disk has in the run's folder, but for [`only_here`](Self::only_here).
    pub(crate) fn here(&self) -> Live<Tree> {
        let mut tree = Tree::new();
        let mut folders = vec![(self.at(""), String::new())];
        while let Some((folder, above)) = folders.pop() {
            let entries = match fs::read_dir(&folder) {
                Err(error) if above.is_empty() && error.kind() == io::ErrorKind::NotFound => break,
                entries => entries.map_err(disk("the sync folder"))?,
            };
            for entry in entries {
                let entry = entry.map_err(disk("the sync folder"))?;
                let path = format!("{above}{}", entry.file_name().to_string_lossy());
                if self.only_here.contains(&path) {
                    continue;
                }
                let kind = entry.file_type().map_err(disk("the sync folder"))?;
                let node = if kind.is_dir() {
                    folders.push((entry.path(), format!("{path}/")));
                    Node::Folder
                } else if kind.is_file() {
                    Node::file::<C>(&fs::read(entry.path()).map_err(disk("a synced file"))?)
                } else {
                    Node::Other
                };
                tree.insert(path, node);
            }
        }
        Ok(tree)
    }

    fn home(&self) -> PathBuf {
        self.dir.path().join("home")
    }

    /// A place on the same disk that is not synced.
    pub(crate) fn elsewhere(&self, name: &str) -> PathBuf {
        self.home().join(name)
    }

    /// Where `path` of the run's folder is on this computer.
    pub(crate) fn at(&self, path: impl AsRef<Path>) -> PathBuf {
        self.folder.join(self.bench.path()).join(path)
    }

    /// Writes a file where it is, as most programs do.
    pub(crate) fn write(&self, path: &str, content: &[u8]) -> Live {
        put_file(&self.at(path), content)
    }

    pub(crate) fn rename(&self, from: &str, to: &str) -> Live {
        fs::rename(self.at(from), self.at(to)).map_err(disk("a rename"))
    }

    pub(crate) fn remove(&self, path: &str) -> Live {
        let path = self.at(path);
        let done = if path.is_dir() {
            fs::remove_dir_all(&path)
        } else {
            fs::remove_file(&path)
        };
        done.map_err(disk("a removal"))
    }

    pub(crate) fn inode(&self, path: &str) -> Live<u64> {
        let found = fs::metadata(self.at(path)).map_err(disk(path))?;
        Ok(found.ino())
    }

    /// The content of every file in this computer's trash.
    pub(crate) fn trashed(&self) -> Live<Vec<Vec<u8>>> {
        let mut found = Vec::new();
        let mut folders = vec![self.home().join(".local/share/Trash/files")];
        while let Some(folder) = folders.pop() {
            let entries = match fs::read_dir(&folder) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                entries => entries.map_err(disk("the trash"))?,
            };
            for entry in entries {
                let path = entry.map_err(disk("the trash"))?.path();
                if path.is_dir() {
                    folders.push(path);
                } else {
                    found.push(fs::read(path).map_err(disk("the trash"))?);
                }
            }
        }
        Ok(found)
    }

    /// The issues with something in the run's folder. The rest of the drive may have some: what is
    /// never synced.
    pub(crate) fn issues(&self) -> Live<Vec<Issue>> {
        let ours = self.bench.path();
        let view = self.view()?;
        let issues = view.issues.iter();
        Ok(issues
            .filter(|issue| issue.path.starts_with(&ours))
            .map(without_words)
            .collect())
    }

    /// All the engine shows, for the person running the tests. What is not in the run's folder has names that
    /// are not the tests' own: it is only counted.
    fn shown(&self, view: &View) -> String {
        let ours = self.bench.path();
        let mut view = view.clone();
        let mut others = 0;
        let issues = only_ours(&view.issues, &ours, |issue| &issue.path, &mut others);
        view.issues = Arc::new(issues.iter().map(without_words).collect());
        let activity = only_ours(&view.activity, &ours, |done| &done.path, &mut others);
        view.activity = Arc::new(activity);
        view.transfers = only_ours(&view.transfers, &ours, |file| &file.path, &mut others);
        if let Some(stop) = &mut view.stop {
            let files = only_ours(&stop.files, &ours, |file| &file.path, &mut others);
            stop.files = Arc::new(files);
        }
        format!("{view:#?}\nand {others} more outside the run's folder")
    }

    /// Waits until the engine has no question left about whom its uploads overtook. When the drive's history
    /// does not say, it gives up by itself after 5 minutes (`LISTED_WITHIN` of `src/overtaken.rs`).
    pub(crate) async fn knows_whom_it_overtook(&mut self) -> Live<Arc<View>> {
        let began = Instant::now();
        loop {
            // The names of these records begin so (`RECORD`, there).
            let records = self.database.store().uploads(self.root).map_err(state)?;
            if !records.iter().any(|name| name.starts_with('o')) {
                // Of a look that began after that, so that it shows what came of it.
                return self.rest().await;
            }
            ensure(began.elapsed() < LIMIT * 2, || {
                "the engine does not find out whether it overtook somebody".to_owned()
            })?;
            // The engine asks once in every look.
            self.rest().await?;
            tokio::time::sleep(FEED).await;
        }
    }

    /// The address of the upload under way, once the drive gave one. A secret: never show it.
    pub(crate) fn upload_address(&self) -> Live<Option<String>> {
        let store = self.database.store();
        for name in store.uploads(self.root).map_err(state)? {
            let Some(text) = store.upload(self.root, &name).map_err(state)? else {
                continue;
            };
            // Not with the error's own words, which may quote the text.
            let kept: serde_json::Value = serde_json::from_str(&text)
                .map_err(|_| "the record of an upload is not JSON".to_owned())?;
            if let Some(address) = kept["session"].as_str().and_then(C::upload_address) {
                return Ok(Some(address));
            }
        }
        Ok(None)
    }

    /// Waits until the upload whose address was `address` is done, and sees that no other took its
    /// place: a file that is begun again gets another address.
    pub(crate) async fn finishes(&self, address: &str, path: &str) -> Live {
        let began = Instant::now();
        let ours = self.bench.path().join(path);
        loop {
            match self.upload_address()? {
                // Neither of the two is shown.
                Some(now) => ensure(now == address, || {
                    "the upload began again instead of going on".to_owned()
                })?,
                None if self.did(&Done::Uploaded, &ours)? => return Ok(()),
                None => {}
            }
            let view = self.view()?;
            ensure(began.elapsed() < LIMIT, || {
                format!("the upload does not end: {}", self.shown(&view))
            })?;
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Whether the engine tells that it did `what` with the file at `path` of the sync folder.
    fn did(&self, what: &Done, path: &Path) -> Live<bool> {
        let view = self.view()?;
        let mut activity = view.activity.iter();
        Ok(activity.any(|done| done.what == *what && done.path == path))
    }

    /// The parts of downloads in the run's folder: which file each is, and how much it has.
    pub(crate) fn parts(&self) -> Live<Vec<(u64, u64)>> {
        let mut parts = Vec::new();
        for entry in fs::read_dir(self.at("")).map_err(disk("the sync folder"))? {
            let entry = entry.map_err(disk("the sync folder"))?;
            if entry
                .file_name()
                .as_encoded_bytes()
                .starts_with(b".asya-drive-tmp")
            {
                let part = entry.metadata().map_err(disk("a part"))?;
                parts.push((part.ino(), part.len()));
            }
        }
        Ok(parts)
    }
}

/// An issue without the sentence that may be the provider's own, and so name somebody.
fn without_words(issue: &Issue) -> Issue {
    let mut issue = issue.clone();
    issue.detail = issue.detail.map(|_| "(not shown here)".to_owned());
    issue
}

/// Those of `all` whose path is below `ours`; the others are only counted.
fn only_ours<T: Clone>(
    all: &[T],
    ours: &Path,
    path: impl Fn(&T) -> &Path,
    others: &mut usize,
) -> Vec<T> {
    let found: Vec<T> = (all.iter())
        .filter(|one| path(one).starts_with(ours))
        .cloned()
        .collect();
    *others += all.len() - found.len();
    found
}

/// What there is to say of an engine that said "Up to date".
#[derive(Debug, PartialEq, Eq)]
enum Judged {
    True,
    /// The drive may still have to list what it confirmed.
    NotYet,
    False(String),
}

/// `wrong` is what is not as it should be. An engine that did more was not done, whatever came of it.
fn judged(is_idle: bool, wrong: Option<String>, has_time: bool) -> Judged {
    if !is_idle {
        let wrong = wrong.unwrap_or_else(|| "all is right now".to_owned());
        return Judged::False(format!("it did more afterwards. {wrong}"));
    }
    match wrong {
        None => Judged::True,
        Some(_) if has_time => Judged::NotYet,
        Some(wrong) => Judged::False(wrong),
    }
}

fn put_file(path: &Path, content: &[u8]) -> Live {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder).map_err(disk("a folder"))?;
    }
    fs::write(path, content).map_err(disk("a file"))
}

/// Where `found` is not `expected`, a line for each.
fn differences(whose: &str, found: &Tree, expected: &Tree) -> String {
    let mut text = String::new();
    for (path, node) in expected {
        if found.get(path) != Some(node) {
            // Writing to a text does not fail.
            let _ = writeln!(text, "{whose}, {path}: {:?}, not {node:?}", found.get(path));
        }
    }
    for path in found.keys().filter(|path| !expected.contains_key(*path)) {
        let _ = writeln!(text, "{whose}, {path} is too much");
    }
    text
}

/// Waits until all `machines` say "Up to date" and have, like the drive, what `is_right` takes. Then
/// nothing may be left to do: another look of each does nothing.
pub(crate) async fn in_step<C: Cloud>(
    machines: &mut [&mut Machine<'_, C>],
    is_right: impl Fn(&Tree) -> Live,
) -> Live<Tree> {
    let bench = machines.first().ok_or("no computer")?.bench;
    let began = Instant::now();
    let (there, did) = loop {
        let mut did = Vec::new();
        for machine in &mut *machines {
            did.push(machine.rest().await?.activity.len());
        }
        let why = match all_have(bench, machines, &is_right).await {
            Ok(there) => break (there, did),
            Err(why) => why,
        };
        ensure(began.elapsed() < LIMIT, || {
            format!("everything is up to date, but not in step:\n{why}")
        })?;
        // For the feed, which may be behind.
        tokio::time::sleep(FEED).await;
    };
    for (machine, did) in machines.iter_mut().zip(did) {
        let view = machine.rest().await?;
        ensure(view.activity.len() == did, || {
            let (more, mut others) = (&view.activity[did..], 0);
            let ours = only_ours(more, &bench.path(), |done| &done.path, &mut others);
            format!(
                "all was in step, and {} did more: {ours:#?}, and {others} outside the run's folder",
                machine.device
            )
        })?;
    }
    all_have(bench, machines, &is_right).await?;
    Ok(there)
}

/// What the drive has, when it is right and everybody here has the same.
async fn all_have<C: Cloud>(
    bench: &Bench<C>,
    machines: &[&mut Machine<'_, C>],
    is_right: &impl Fn(&Tree) -> Live,
) -> Live<Tree> {
    let there = bench.there().await?;
    is_right(&there)?;
    for machine in machines {
        let here = machine.here()?;
        let differ = differences(machine.device, &here, &there);
        ensure(differ.is_empty(), || differ)?;
    }
    Ok(there)
}

/// Whether a tree is exactly this one.
pub(crate) fn exactly(expected: Tree) -> impl Fn(&Tree) -> Live {
    move |found| {
        let differ = differences("on the drive", found, &expected);
        ensure(differ.is_empty(), || differ)
    }
}

/// Files by path and content, and the folders they are in. A path that ends with `/` is an empty
/// folder.
pub(crate) fn tree<C: Cloud>(files: &[(&str, &[u8])]) -> Tree {
    let mut tree = Tree::new();
    for (path, content) in files {
        for (end, _) in path.match_indices('/') {
            tree.insert(path[..end].to_owned(), Node::Folder);
        }
        if !path.ends_with('/') {
            tree.insert((*path).to_owned(), Node::file::<C>(content));
        }
    }
    tree
}

/// These need no account and run with every `cargo test`.
mod tests {
    use super::*;

    #[test]
    fn what_is_outside_the_runs_folder_is_only_counted() {
        let all = ["home/run/a", "home/other", "home/running", "home/run"].map(PathBuf::from);
        let mut others = 1;
        let ours = only_ours(&all, Path::new("home/run"), |path| path, &mut others);
        assert_eq!((ours, others), (vec![all[0].clone(), all[3].clone()], 3));
    }

    #[test]
    fn up_to_date_is_not_true_when_more_was_done_after_it() {
        let wrong = || Some("a file is missing".to_owned());
        for has_time in [true, false] {
            // Said while an upload was still to come, which then came.
            for wrong in [None, wrong()] {
                assert!(matches!(judged(false, wrong, has_time), Judged::False(_)));
            }
            assert_eq!(judged(true, None, has_time), Judged::True);
        }
        assert_eq!(judged(true, wrong(), true), Judged::NotYet);
        let end = Judged::False("a file is missing".to_owned());
        assert_eq!(judged(true, wrong(), false), end);
    }
}
