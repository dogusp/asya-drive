//! Choosing the folders to sync once an account syncs (DESIGN §19): what a choice would do, making it, and
//! the few seconds in which it can be taken back.
//!
//! **Nothing on the drive is ever deleted by a choice.** Making one only writes down which folders are left
//! out. The engine reads that, uploads what is new or was changed in them, moves to the trash what the drive
//! has, and leaves on this computer what the drive does not take (ARCHITECTURE §6, "Excluding a folder");
//! [`super::leaving`] follows it. For an account that only downloads nothing is uploaded, so what is new or
//! was changed stays as well.
//!
//! A choice is looked at twice: when the user makes it, and when its time is over. In between the drive, the
//! folder and the account may have changed, so everything that speaks against it is asked again, and a
//! choice somebody else made meanwhile is never overwritten.

use std::{
    collections::{HashMap, HashSet},
    ffi::OsStr,
    fmt::Write as _,
    io,
    ops::ControlFlow,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use asya_drive_engine::{ContentHash, Group, Issue, View, Way};
use asya_drive_gdrive::Md5Hasher;
use asya_drive_ipc::{
    DaemonError,
    types::{FolderFiles, PendingSelection, SelectionAnswer, SelectionPreview, SelectionResult},
};
use asya_drive_local::{
    Error, FileState, Name, Reading, RelPath, RootRecord, ScanEvent, ScanOptions, SyncRoot,
};
use asya_drive_log::chain;
use asya_drive_onedrive::{NameFor, QuickXorHasher, check_name};
use asya_drive_state::{DriveId, ItemId, LocalIdentity, LocalState, Timestamp};
use sha2::{Digest as _, Sha256};
use tracing::{debug, info, warn};
use zbus::names::OwnedUniqueName;

use super::{
    disk::Room,
    leaving::{self, is_the_users, place},
    record::{FolderState, local_record},
    setup::unknown_check,
};
use crate::{
    Running,
    cancel::Cancel,
    folders::item_id,
    pending::{self, Change, NotMade, Subject},
    provider::Service,
    shared::Entry,
    tree::{
        TreeError,
        choice::{Going, Missing, SyncedFile},
    },
};

/// A choice of folders, as it was looked at when the user made it.
#[derive(Debug, Clone)]
struct Choice {
    caller: OwnedUniqueName,
    drive: DriveId,
    excluded: Vec<ItemId>,
    /// What was left out then.
    before: HashSet<ItemId>,
}

/// The previews being worked out: the newest of each connection for each account. The window asks for one at
/// every change of a box, and only the last one matters.
#[derive(Debug, Default)]
pub(crate) struct Previews {
    last: u64,
    running: HashMap<(OwnedUniqueName, String), (u64, Cancel)>,
}

impl Previews {
    /// Begins one of `caller` for `account`, and ends the one before it; gives its number, and what ends it.
    fn begin(&mut self, caller: &OwnedUniqueName, account: &str) -> (u64, Cancel) {
        self.last += 1;
        let new = (self.last, Cancel::new());
        let of = (caller.clone(), account.to_owned());
        if let Some((_, older)) = self.running.insert(of, new.clone()) {
            older.cancel();
        }
        new
    }

    /// Ends the one of `caller` for `account`: they have chosen.
    fn stop(&mut self, caller: &OwnedUniqueName, account: &str) {
        let of = (caller.clone(), account.to_owned());
        if let Some((_, running)) = self.running.remove(&of) {
            running.cancel();
        }
    }

    /// The one with this number is done.
    fn end(&mut self, caller: &OwnedUniqueName, account: &str, number: u64) {
        let of = (caller.clone(), account.to_owned());
        if self.running.get(&of).is_some_and(|(now, _)| *now == number) {
            self.running.remove(&of);
        }
    }

    /// Ends those of a connection that left the bus.
    pub(crate) fn forget(&mut self, caller: &OwnedUniqueName) {
        self.running.retain(|(of, _), (_, cancel)| {
            let stays = of != caller;
            if !stays {
                cancel.cancel();
            }
            stays
        });
    }
}

/// How many files of a folder are on the drive only in part, or not at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Unsent {
    /// New, or changed since they were synced: they go up before the folder leaves.
    goes_up: u64,
    /// They stay: the drive does not get them as they are.
    stays: u64,
}

fn answer(result: SelectionResult, change: Option<String>) -> SelectionAnswer {
    SelectionAnswer { result, change }
}

/// Why no folders can be chosen for the account now, if that is so.
pub(super) fn not_now(live: &Entry<'_>) -> Option<SelectionResult> {
    // Without a folder a choice is only written down.
    let folder = live.record.folder.as_ref()?;
    if folder.state != FolderState::Bound {
        Some(SelectionResult::SettingUp)
    } else if live.is_replaced() {
        Some(SelectionResult::DriveReplaced)
    } else if live.synced.has_folder_problem() {
        // Before the stop, as in the account's state: its answer would do nothing now.
        Some(SelectionResult::FolderProblem)
    } else {
        // Nor while the database cannot be used, which says so itself.
        let is_stopped = live.synced.stop().is_some() && !live.answers_wait_for_the_folder();
        is_stopped.then_some(SelectionResult::SafetyStop)
    }
}

/// The same as text, for a choice whose time is over.
fn why(result: SelectionResult) -> &'static str {
    match result {
        SelectionResult::SettingUp => "the sync folder has to be set up first",
        SelectionResult::DriveReplaced => "another drive is in the place of the account's",
        SelectionResult::SafetyStop => "a safety stop waits for its answer",
        SelectionResult::FolderProblem => "the sync folder has a problem",
        SelectionResult::Applied | SelectionResult::Waiting | SelectionResult::Unknown => {
            "the folders cannot be chosen now"
        }
    }
}

fn ids(folders: &[String]) -> Result<Vec<ItemId>, DaemonError> {
    folders.iter().map(|id| item_id(id)).collect()
}

fn texts(folders: &[ItemId]) -> Vec<String> {
    folders.iter().map(|id| id.as_str().to_owned()).collect()
}

/// Whether the drive does not take what `issue` is about, or this computer does not give it: then it is not
/// sent before its folder leaves. Names are looked at apart ([`takes_name`]): of those the drive cannot
/// hold and those that something else has there only the first stay, and the group does not tell them apart.
fn never_goes_up(issue: &Issue) -> bool {
    match issue.group {
        Group::NameTakenHere
        | Group::LikeUnsynced
        | Group::OnlyHere
        | Group::StaysHere
        | Group::NotCompared
        | Group::Unreadable
        | Group::TooLarge
        | Group::NoPermission
        | Group::NoAccess
        | Group::ReadOnlyHere
        | Group::UploadPermission
        | Group::Refused
        | Group::Links
        | Group::LinkInTrash
        | Group::LinkCopy
        | Group::OnlineUnknown
        | Group::OnlineGone
        | Group::Special
        | Group::OtherDisk => true,
        // One that does not come down says nothing of what is here.
        Group::Malware => issue.way == Some(Way::Up),
        _ => false,
    }
}

/// Whether the drive can hold the name. None holds one that is no text.
fn takes_name(service: Service, name: &OsStr, what: NameFor) -> bool {
    name.to_str().is_some_and(|name| match service {
        Service::OneDrive => check_name(name.as_bytes(), what).is_ok(),
        Service::Google => true,
    })
}

/// Where what never goes up is, as far as the engine has found it.
fn not_sent(view: Option<&Arc<View>>) -> HashSet<PathBuf> {
    let issues = view.into_iter().flat_map(|view| view.issues.iter());
    issues
        .filter(|issue| never_goes_up(issue))
        .map(|issue| issue.path.clone())
        .collect()
}

fn identity(state: &FileState) -> LocalIdentity {
    let identity = state.identity;
    LocalIdentity {
        fs_id: identity.fs_id,
        inode: identity.inode,
        birth: identity.birth.map(|birth| Timestamp {
            sec: birth.sec(),
            nsec: birth.nsec(),
        }),
    }
}

/// Whether nobody changed the file since it was synced as `synced`.
fn is_as_synced(now: &FileState, synced: &LocalState) -> bool {
    identity(now) == synced.identity
        && now.size == synced.size
        && (now.mtime.sec(), now.mtime.nsec()) == (synced.mtime.sec, synced.mtime.nsec)
}

impl Unsent {
    fn add(&mut self, end: End) {
        match end {
            End::Goes => {}
            End::GoesUp => self.goes_up += 1,
            End::Stays => self.stays += 1,
        }
    }
}

/// What becomes of a file when its folder leaves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    /// To the trash: the drive has it.
    Goes,
    /// The same, once it is uploaded.
    GoesUp,
    Stays,
}

/// A file with another time than the one that was synced, and its size.
struct Undecided<'a> {
    /// Its folder's place among those that go.
    at: usize,
    place: RelPath,
    state: FileState,
    /// The hash of what was synced.
    synced: &'a str,
    /// What becomes of it when it has that content still, and when not.
    same: End,
    changed: End,
}

/// What a look at the folders that would leave needs.
struct Look {
    root: PathBuf,
    record: RootRecord,
    going: Vec<Going>,
    service: Service,
    /// The account sends what is new or changed here.
    both_ways: bool,
    not_sent: HashSet<PathBuf>,
    /// Until when the folders are looked through.
    until: Instant,
    /// Until when contents are compared after that.
    compares_until: Instant,
    /// Nobody waits for it any more.
    cancel: Cancel,
}

impl Look {
    /// What is in each of the folders and not on the drive; `None` when they could not be looked through
    /// in time. **This blocks.**
    fn through(&self) -> Option<Vec<Unsent>> {
        if self.going.is_empty() {
            return Some(Vec::new());
        }
        // What is online only is told by the facts the state database has of it, as any other file, and never read.
        let root = SyncRoot::open(&self.root, self.record)
            .map(SyncRoot::with_online_only)
            .inspect_err(|error| {
                debug!(error = %chain(error), "cannot look through the folders that would leave");
            })
            .ok()?;
        // Everything is counted before the first content is read: comparing them never costs the answer.
        let mut open = Vec::new();
        let mut found = Vec::with_capacity(self.going.len());
        for (at, going) in self.going.iter().enumerate() {
            found.push(self.through_one(&root, (at, going), &mut open)?);
        }
        for file in open {
            let is_same = self.has_content(&root, &file);
            found[file.at].add(if is_same { file.same } else { file.changed });
        }
        Some(found)
    }

    /// Looks through the folder `going`, the one at `at`, and puts into `open` the files of which only
    /// their content can tell.
    fn through_one<'a>(
        &self,
        root: &SyncRoot,
        (at, going): (usize, &'a Going),
        open: &mut Vec<Undecided<'a>>,
    ) -> Option<Unsent> {
        let start = place(&going.path)?;
        let mut unsent = Unsent::default();
        let scanned = root.scan(&start, ScanOptions::default(), &mut |event| {
            if self.cancel.is_cancelled() || Instant::now() >= self.until {
                return ControlFlow::Break(());
            }
            match event {
                ScanEvent::File {
                    folder,
                    name,
                    state,
                } => {
                    let place = folder.join(name);
                    let known = going.file(place.as_path(), &identity(&state));
                    let is_untouched =
                        known.is_some_and(|known| is_as_synced(&state, &known.local));
                    let end = self.end_of(going, place.as_path(), known, is_untouched);
                    // Saved again as it was, or only touched: the engine takes it for one nobody changed.
                    let of_size = known.filter(|known| known.local.size == state.size);
                    match of_size.and_then(|known| known.hash.as_deref()) {
                        Some(synced) if !is_untouched => open.push(Undecided {
                            at,
                            same: self.end_of(going, place.as_path(), known, true),
                            changed: end,
                            place,
                            state,
                            synced,
                        }),
                        _ => unsent.add(end),
                    }
                }
                ScanEvent::Skipped { reason, .. } if is_the_users(reason) => unsent.stays += 1,
                ScanEvent::Unreadable { .. } => unsent.stays += 1,
                // Nobody knows what is in it.
                ScanEvent::FolderEnd {
                    reading: Reading::Unreadable(_),
                    ..
                } => return ControlFlow::Break(()),
                _ => {}
            }
            ControlFlow::Continue(())
        });
        match scanned {
            Ok(_) => Some(unsent),
            // It is not there, so nothing goes.
            Err(Error::NotFound) => Some(Unsent::default()),
            Err(_) => None,
        }
    }

    /// What becomes of the file at `path`, which was synced as `known` and `is_untouched` since or not.
    fn end_of(
        &self,
        going: &Going,
        path: &Path,
        known: Option<&SyncedFile>,
        is_untouched: bool,
    ) -> End {
        if is_untouched && known.is_some_and(|known| known.goes) {
            return End::Goes;
        }
        // An untouched one whose newer version the drive has is not sent, and does not leave either.
        let goes_up = self.both_ways
            && known.is_none_or(|known| !is_untouched && known.takes_edits)
            && self.is_taken(&going.path, path)
            && self.can_be_read(path);
        if goes_up { End::GoesUp } else { End::Stays }
    }

    /// Whether the file has the content that was synced. Also false when there is no time to compare them.
    fn has_content(&self, root: &SyncRoot, file: &Undecided<'_>) -> bool {
        match self.service {
            Service::OneDrive => self.hashes_to::<QuickXorHasher>(root, file),
            Service::Google => self.hashes_to::<Md5Hasher>(root, file),
        }
    }

    fn hashes_to<H: ContentHash>(&self, root: &SyncRoot, file: &Undecided<'_>) -> bool {
        let mut hashing = Hashing {
            hash: H::default(),
            look: self,
        };
        // Without writing the file to the disk first, which can take longer than anybody waits.
        hashing.is_in_time()
            && root
                .glance_at_file(&file.place, &file.state, &mut hashing)
                .is_ok()
            && hashing.hash.finish() == file.synced
    }

    /// Whether the user may read the file; one they may not is never sent. What else can be wrong with it
    /// is found out by the engine.
    fn can_be_read(&self, path: &Path) -> bool {
        asya_drive_local::may_read(&self.root.join(path))
    }

    /// Whether the drive takes the file at `path`, which is somewhere in `folder`, as far as anybody knows.
    /// A name that something else has there is no matter: the file goes up under another.
    fn is_taken(&self, folder: &Path, path: &Path) -> bool {
        let names = path.strip_prefix(folder).unwrap_or(path);
        let above = names.parent().into_iter().flat_map(Path::iter);
        above
            .map(|name| (name, NameFor::Folder))
            .chain(names.file_name().map(|name| (name, NameFor::File)))
            .all(|(name, what)| takes_name(self.service, name, what))
            && !path.ancestors().any(|at| self.not_sent.contains(at))
    }
}

/// Takes the hash of a file for `look`, for as long as that has time.
struct Hashing<'a, H> {
    hash: H,
    look: &'a Look,
}

impl<H> Hashing<'_, H> {
    fn is_in_time(&self) -> bool {
        !self.look.cancel.is_cancelled() && Instant::now() < self.look.compares_until
    }
}

impl<H: ContentHash> io::Write for Hashing<'_, H> {
    fn write(&mut self, piece: &[u8]) -> io::Result<usize> {
        if !self.is_in_time() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        self.hash.update(piece);
        Ok(piece.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The folders with files, by `which` of them count.
fn listed(going: &[(String, Unsent)], which: impl Fn(&Unsent) -> u64) -> Vec<FolderFiles> {
    let folders = going.iter().map(|(folder, unsent)| FolderFiles {
        folder: folder.clone(),
        count: which(unsent),
    });
    folders.filter(|folder| folder.count > 0).collect()
}

/// Names what the user is told of the choice of `excluded` for `account`, by which the folders at the places
/// `going` leave; the bytes are no part of it.
fn name_of(
    account: &str,
    excluded: &[ItemId],
    going: &[String],
    preview: &SelectionPreview,
) -> String {
    let mut hash = Sha256::new();
    let mut add = |text: &str| {
        hash.update(text.len().to_le_bytes());
        hash.update(text.as_bytes());
    };
    add(account);
    for id in excluded {
        add(id.as_str());
    }
    // Another choice before this one can have the same end, and the same number of folders go.
    add(&going.len().to_string());
    for folder in going {
        add(folder);
    }
    add(if preview.two_way { "both ways" } else { "down" });
    for files in [&preview.unuploaded, &preview.local_only] {
        let Some(files) = files else {
            add("not known");
            continue;
        };
        add(&files.len().to_string());
        for one in files {
            add(&one.folder);
            add(&one.count.to_string());
        }
    }
    let hash = hash.finalize();
    hash.iter().take(16).fold(String::new(), |mut name, byte| {
        // Writing to a text never fails.
        let _ = write!(name, "{byte:02x}");
        name
    })
}

/// How many of the folders at `paths`, by their names on the drive, are in the folder `root`.
fn present(root: &Path, paths: &[Vec<String>]) -> u64 {
    let here = paths.iter().filter(|path| {
        let names = path.iter().map(|name| Name::from_remote(name).ok());
        let place: Option<PathBuf> = names
            .map(|name| name.map(|name| PathBuf::from(name.as_os_str())))
            .collect();
        // A link is not the folder.
        place.is_some_and(|place| {
            root.join(place)
                .symlink_metadata()
                .is_ok_and(|found| found.is_dir())
        })
    });
    u64::try_from(here.count()).unwrap_or(u64::MAX)
}

impl Running {
    /// What the choice that leaves out `excluded`, but nothing at or below one of `include`, would do.
    /// For an account without a folder `check` names the one the user has in mind. A newer one that
    /// `caller` asks for the account ends it.
    pub(crate) async fn preview_selection(
        &self,
        caller: &OwnedUniqueName,
        account: &str,
        excluded: &[String],
        include: &[String],
        check: Option<&str>,
    ) -> Result<SelectionPreview, DaemonError> {
        self.visible(account, |_| ())?;
        let (number, cancel) = self
            .shared
            .with(|state| state.previews.begin(caller, account));
        let preview = tokio::select! {
            biased;
            () = cancel.cancelled() => Err(DaemonError::Failed(
                "a newer preview, or a choice, took the place of this one".to_owned(),
            )),
            preview = self.look_ahead(caller, account, (excluded, include), check, &cancel) => preview,
        };
        self.shared
            .with(|state| state.previews.end(caller, account, number));
        preview
    }

    async fn look_ahead(
        &self,
        caller: &OwnedUniqueName,
        account: &str,
        (excluded, include): (&[String], &[String]),
        check: Option<&str>,
        cancel: &Cancel,
    ) -> Result<SelectionPreview, DaemonError> {
        let (excluded, include) = (ids(excluded)?, ids(include)?);
        let own = self.visible(account, |live| {
            let folder = live.record.folder.as_ref()?;
            Some((folder.files().to_owned(), live.is_two_way()))
        })?;
        let (own, two_way) = own.unzip();
        let checked = match check {
            Some(token) if own.is_none() => {
                let path = self.checked_path(caller, account, token);
                Some(path.ok_or_else(unknown_check)?)
            }
            _ => None,
        };
        let opened = self.opened(account).await?;
        let (tree, drive) = (opened.tree, opened.drive);
        let chosen = tree
            .chosen(drive.clone(), excluded, include, Missing::Refused)
            .await
            .map_err(TreeError::reply)?;
        let excluded = chosen.excluded.clone();
        let (changes, coming) = tree
            .changes(drive.clone(), chosen)
            .await
            .map_err(TreeError::reply)?;
        let mut preview = SelectionPreview {
            unuploaded: Some(Vec::new()),
            local_only: Some(Vec::new()),
            two_way: two_way.unwrap_or_default(),
            ..SelectionPreview::default()
        };
        let mut places = Vec::new();
        if own.is_some() {
            let here = tree.here(drive, changes, cancel.clone()).await;
            let here = here.map_err(TreeError::reply)?;
            preview.download_bytes = coming.map(|bytes| bytes.saturating_sub(here.bytes_back));
            preview.remove_folders = u64::try_from(here.going.len()).unwrap_or(u64::MAX);
            preview.remove_bytes = here.going.iter().map(|going| going.bytes).sum();
            let record = here.root.as_ref().and_then(local_record);
            let going = here.going.iter();
            places = going
                .map(|going| going.path.to_string_lossy().into_owned())
                .collect();
            self.look_through(account, record, here.going, &mut preview, cancel)
                .await?;
        } else {
            let bytes = tree.kept_bytes(drive, &excluded).await;
            preview.download_bytes = bytes.map_err(TreeError::reply)?;
            if let Some(path) = checked.clone() {
                let paths = changes.paths;
                let look = self.in_folder(path.clone(), move || present(&path, &paths));
                preview.present_unchecked = known_in_time(look.await)?;
            }
        }
        if let Some(path) = own.or(checked) {
            let look = self.in_folder(path.clone(), move || Room::of(&path));
            if let Some(room) = known_in_time(look.await)?.flatten() {
                preview.free_bytes = Some(room.free);
                preview.disk_bytes = Some(room.size);
                preview.space = preview.download_bytes.map(|bytes| room.fits(bytes));
            }
        }
        preview.id = name_of(account, &excluded, &places, &preview);
        Ok(preview)
    }

    /// Puts into `preview` what is in the folders `going` and not on the drive.
    async fn look_through(
        &self,
        account: &str,
        record: Option<RootRecord>,
        going: Vec<Going>,
        preview: &mut SelectionPreview,
        cancel: &Cancel,
    ) -> Result<(), DaemonError> {
        if going.is_empty() {
            return Ok(());
        }
        let of_account = self.visible(account, |live| {
            let folder = live.record.folder.as_ref()?;
            let not_sent = not_sent(live.synced.view.as_ref());
            let service = live.service();
            Some((folder.files().to_owned(), service, not_sent))
        })?;
        let names: Vec<String> = going
            .iter()
            .map(|going| going.path.to_string_lossy().into_owned())
            .collect();
        let found = match of_account.zip(record) {
            None => None,
            Some(((root, service, not_sent), record)) => {
                let (now, limit) = (Instant::now(), self.shared.env.timing.engine_end);
                let look = Look {
                    root: root.clone(),
                    record,
                    going,
                    service,
                    both_ways: preview.two_way,
                    not_sent,
                    until: now + limit.mul_f32(0.7),
                    compares_until: now + limit.mul_f32(0.8),
                    cancel: cancel.clone(),
                };
                known_in_time(self.in_folder(root, move || look.through()).await)?.flatten()
            }
        };
        let found: Option<Vec<(String, Unsent)>> =
            found.map(|found| names.into_iter().zip(found).collect());
        preview.unuploaded = found
            .as_ref()
            .map(|all| listed(all, |unsent| unsent.goes_up));
        preview.local_only = found.as_ref().map(|all| listed(all, |unsent| unsent.stays));
        Ok(())
    }

    /// Leaves out `excluded`, but nothing at or below one of `include`, after `grace` seconds in which
    /// the caller can take it back.
    pub(crate) async fn apply_selection(
        &self,
        caller: &OwnedUniqueName,
        account: &str,
        excluded: &[String],
        include: &[String],
        grace: u32,
    ) -> Result<SelectionAnswer, DaemonError> {
        let (excluded, include) = (ids(excluded)?, ids(include)?);
        self.shared
            .with(|state| state.previews.stop(caller, account));
        if let Some(result) = self.may_choose(account)? {
            return Ok(answer(result, None));
        }
        let opened = self.opened(account).await?;
        let chosen = opened
            .tree
            .chosen(opened.drive.clone(), excluded, include, Missing::Refused)
            .await
            .map_err(TreeError::reply)?;
        let change = Change {
            caller: caller.clone(),
            account: account.to_owned(),
            subject: Subject::Selection(texts(&chosen.excluded)),
        };
        let choice = Choice {
            caller: caller.clone(),
            drive: opened.drive,
            excluded: chosen.excluded,
            before: chosen.before,
        };
        if grace == 0 {
            let older = pending::instead(&self.shared, &change);
            let _turn = older.turn().await?;
            let result = self.choose(account, choice).await?;
            if result.is_none() {
                older.done();
            }
            return Ok(answer(result.unwrap_or(SelectionResult::Applied), None));
        }
        let running = Self {
            shared: Arc::clone(&self.shared),
        };
        let of = account.to_owned();
        let make = Box::pin(async move {
            match running.choose(&of, choice).await? {
                None => Ok(()),
                Some(result) => Err(NotMade::from(DaemonError::Failed(why(result).to_owned()))),
            }
        });
        let grace = Duration::from_secs(grace.into());
        let id = pending::start(&self.shared, change, grace, make)?;
        Ok(answer(SelectionResult::Waiting, Some(id)))
    }

    /// Whether folders can be chosen for the account now, or why not.
    fn may_choose(&self, account: &str) -> Result<Option<SelectionResult>, DaemonError> {
        self.visible(account, |live| {
            if live.signing_out {
                return Err(DaemonError::Busy(
                    "the account is being signed out".to_owned(),
                ));
            }
            Ok(not_now(live))
        })?
    }

    /// Writes `choice` down and has the engine act on it; or gives why that cannot be now.
    async fn choose(
        &self,
        account: &str,
        choice: Choice,
    ) -> Result<Option<SelectionResult>, DaemonError> {
        // No setup exchanges the folder meanwhile, and no other choice comes in between.
        let _turn = self.shared.setups.lock().await;
        if let Some(result) = self.may_choose(account)? {
            return Ok(Some(result));
        }
        let opened = self.opened(account).await?;
        if opened.drive != choice.drive {
            return Err(DaemonError::Failed(
                why(SelectionResult::DriveReplaced).to_owned(),
            ));
        }
        let (tree, drive) = (opened.tree, opened.drive);
        // What was moved on the drive since is still the same folder; what was deleted there is passed over.
        let chosen = tree
            .chosen(
                drive.clone(),
                choice.excluded,
                Vec::new(),
                Missing::PassedOver,
            )
            .await
            .map_err(TreeError::reply)?;
        let sync = self.visible(account, |live| Arc::clone(&live.sync))?;
        // The caller's own last one may have been on its way when this one came: this is the newer.
        if chosen.before != choice.before && !sync.was_chosen_by(&choice.caller, &chosen.before) {
            return Err(DaemonError::Failed(
                "other folders were chosen for the account meanwhile".to_owned(),
            ));
        }
        let left_out: HashSet<&ItemId> = chosen.excluded.iter().collect();
        let comes_back = chosen.before.iter().any(|id| !left_out.contains(id));
        let in_step_from = if comes_back {
            Some(self.is_out_of_step(account).await)
        } else {
            None
        };
        let count = chosen.excluded.len();
        let now = chosen.excluded.iter().cloned().collect();
        let stored = tree
            .exclude(&self.shared, account, drive, chosen.excluded)
            .await;
        if let Some(before) = in_step_from {
            // As it was when nothing was chosen; a round that has seen the choice counts otherwise.
            let from = stored.as_ref().map_or(before, |status| status.revision);
            self.shared
                .update(account, |live| live.synced.in_step_from = from);
        }
        stored.map_err(TreeError::reply)?;
        // Before the engine is told: the caller's next look at the account knows what is to leave.
        if !leaving::look(&self.shared, account).await {
            // Its host looks again, also while no engine runs.
            sync.poke();
        }
        sync.chose(choice.caller, now);
        sync.tree_changed();
        info!(account = %account, left_out = count, "the folders to sync were chosen");
        Ok(None)
    }

    /// Folders come back that are not here yet: until both sides are in step again, one that is missing here
    /// was not left out (`absent`). No round of the engine counts until the choice is stored; gives the revision
    /// one had to have seen before.
    async fn is_out_of_step(&self, account: &str) -> u64 {
        let before = self.shared.update(account, |live| {
            if let Some(folder) = &mut live.record.folder {
                folder.in_step = None;
            }
            std::mem::replace(&mut live.synced.in_step_from, u64::MAX)
        });
        if let Err(error) = self.shared.persist().await {
            warn!(error = %chain(&error), "cannot write the account file");
            self.shared.persist_until_written();
        }
        before.unwrap_or_default()
    }

    /// The choice of `caller`'s for the account that can still be taken back.
    pub(crate) fn pending_selection(
        &self,
        caller: &OwnedUniqueName,
        account: &str,
    ) -> Result<PendingSelection, DaemonError> {
        self.visible(account, |_| ())?;
        let waiting = self.shared.with(|state| {
            let waiting = state.changes.selection(caller, account);
            waiting.map(|(id, folders)| PendingSelection {
                change: Some(id.to_owned()),
                excluded: folders.to_vec(),
            })
        });
        Ok(waiting.unwrap_or_default())
    }
}

/// What a look at a folder gave; `None` when its disk does not answer in time.
fn known_in_time<T>(looked: Result<T, DaemonError>) -> Result<Option<T>, DaemonError> {
    match looked {
        Err(DaemonError::Busy(_)) => Ok(None),
        looked => looked.map(Some),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use asya_drive_engine::{FolderProblem, State};
    use asya_drive_ipc::types::{ChangeStep, TreeProblem};

    use super::*;
    use crate::{
        file::tests::record,
        shared::Account,
        syncing::{
            issues::tests::issue,
            record::tests::folder,
            shown::tests::{stop, view},
        },
    };

    fn preview() -> SelectionPreview {
        SelectionPreview {
            remove_folders: 1,
            unuploaded: Some(vec![FolderFiles {
                folder: "Work".to_owned(),
                count: 2,
            }]),
            local_only: Some(Vec::new()),
            ..SelectionPreview::default()
        }
    }

    #[test]
    fn a_preview_is_named_by_what_the_user_is_told() {
        let id = |id: &str| ItemId::new(id).unwrap();
        let excluded = [id("A!1"), id("A!2")];
        let work = ["Work".to_owned()];
        let name = name_of("a", &excluded, &work, &preview());
        assert!(asya_drive_ipc::types::is_id(&name), "{name}");
        // The bytes change all the time.
        let grown = SelectionPreview {
            download_bytes: Some(7),
            remove_bytes: 9,
            free_bytes: Some(1),
            ..preview()
        };
        assert_eq!(name_of("a", &excluded, &work, &grown), name);
        let mut others = vec![
            name_of("b", &excluded, &work, &preview()),
            name_of("a", &excluded[..1], &work, &preview()),
            // As many folders, and others.
            name_of("a", &excluded, &["Old".to_owned()], &preview()),
            name_of("a", &excluded, &[], &preview()),
        ];
        for other in [
            SelectionPreview {
                local_only: None,
                ..preview()
            },
            // It is said why they stay.
            SelectionPreview {
                two_way: true,
                ..preview()
            },
            SelectionPreview {
                unuploaded: Some(Vec::new()),
                local_only: preview().unuploaded,
                ..preview()
            },
            SelectionPreview {
                unuploaded: Some(vec![FolderFiles {
                    folder: "Work".to_owned(),
                    count: 3,
                }]),
                ..preview()
            },
        ] {
            others.push(name_of("a", &excluded, &work, &other));
        }
        assert!(!others.contains(&name));
        let different: HashSet<_> = others.iter().collect();
        assert_eq!(different.len(), others.len());
    }

    #[test]
    fn a_name_the_drive_cannot_hold_does_not_go_up() {
        let google = |name: &OsStr| takes_name(Service::Google, name, NameFor::File);
        let onedrive = |name: &OsStr| takes_name(Service::OneDrive, name, NameFor::File);
        let plain = OsStr::new("new.txt");
        assert!(google(plain) && onedrive(plain));
        let colon = OsStr::new("a:b");
        assert!(google(colon) && !onedrive(colon));
        #[cfg(unix)]
        {
            let no_text = asya_drive_portable::os_name(b"a\xff");
            assert!(!google(&no_text) && !onedrive(&no_text));
        }
    }

    #[test]
    fn only_what_the_drive_refused_as_it_is_never_goes_up() {
        let mut up = issue("malware", "Work/up", 1, None);
        up.way = Some(Way::Up);
        let mut down = issue("malware", "Work/down", 1, None);
        down.way = Some(Way::Down);
        let mut now = view(State::UpToDate);
        now.issues = Arc::new(vec![
            up,
            down,
            issue("too_large", "Work/large", 1, None),
            issue("link_copy", "Work/Plan.html", 1, None),
            issue("online_unknown", "Work/copy", 1, None),
            issue("online_gone", "Work/kept", 1, None),
            // These only wait, or get another name.
            issue("quota", "Work/full", 1, Some(2)),
            issue("locked", "Work/open", 1, Some(2)),
            issue("rename_here", "Work/taken", 1, None),
        ]);
        let expected = [
            "Work/up",
            "Work/large",
            "Work/Plan.html",
            "Work/copy",
            "Work/kept",
        ];
        assert_eq!(
            not_sent(Some(&Arc::new(now))),
            HashSet::from(expected.map(PathBuf::from))
        );
        assert!(not_sent(None).is_empty());
    }

    #[test]
    fn contents_are_compared_only_while_there_is_time() {
        let look = |compares_until| Look {
            root: crate::testing::place("/home/ada/OneDrive").into(),
            record: folder("/home/ada/OneDrive").root().unwrap(),
            going: Vec::new(),
            service: Service::OneDrive,
            both_ways: true,
            not_sent: HashSet::new(),
            until: compares_until,
            compares_until,
            cancel: Cancel::new(),
        };
        let write = |look: &Look| {
            let hash = QuickXorHasher::default();
            io::Write::write_all(&mut Hashing { hash, look }, b"piece").is_ok()
        };
        let now = Instant::now();
        let in_time = look(now + Duration::from_secs(3600));
        assert!(write(&in_time));
        in_time.cancel.cancel();
        assert!(!write(&in_time));
        assert!(!write(&look(now)));
    }

    #[test]
    fn without_time_to_compare_contents_all_is_counted_by_its_time() {
        let outer = tempfile::tempdir().unwrap();
        let home = outer.path().join("home");
        let path = home.join("OneDrive");
        crate::testing::private_folder(&path);
        let mut places = crate::Machine::new(&home).places;
        places.temporary = Vec::new();
        places.refuse_memory = false;
        let checked = asya_drive_local::check(&path, &places, &[]).unwrap();
        let root = asya_drive_local::bind(&checked.token, &checked.found, &places, &[]).unwrap();
        let record = root.record();
        crate::testing::private_folder(&path.join("Work"));
        let mut going = Going::default();
        going.path = "Work".into();
        // Both have the size that was synced and another time, and only the first its content too.
        for (inode, name, content) in [(1, "saved", "alpha"), (2, "edited", "omega")] {
            std::fs::write(path.join("Work").join(name), content).unwrap();
            let mut hash = QuickXorHasher::default();
            ContentHash::update(&mut hash, b"alpha");
            let file = SyncedFile {
                local: LocalState {
                    identity: LocalIdentity {
                        fs_id: 1,
                        inode,
                        birth: None,
                    },
                    size: 5,
                    mtime: Timestamp { sec: 1, nsec: 0 },
                },
                hash: Some(ContentHash::finish(hash)),
                goes: true,
                takes_edits: true,
            };
            going.add(Path::new("Work").join(name), file);
        }
        std::fs::write(path.join("Work/new"), "new").unwrap();
        let (now, long) = (Instant::now(), Duration::from_secs(3600));
        for (compares_until, goes_up) in [(now + long, 2), (now, 3)] {
            let look = Look {
                root: path.clone(),
                record,
                going: vec![going.clone()],
                service: Service::OneDrive,
                both_ways: true,
                not_sent: HashSet::new(),
                until: now + long,
                compares_until,
                cancel: Cancel::new(),
            };
            assert_eq!(look.through(), Some(vec![Unsent { goes_up, stays: 0 }]));
        }
    }

    /// A folder that comes back is not here yet, so what is missing was not left out. One more that leaves
    /// changes nothing of that.
    #[tokio::test]
    async fn a_folder_that_comes_back_is_not_in_step_yet() {
        let staged = crate::syncing::leaving::tests::Staged::new(&[]).await;
        let running = Running {
            shared: Arc::clone(&staged.shared),
        };
        staged.shared.update(&staged.id, |live| {
            live.record.folder.as_mut().unwrap().in_step = Some(7);
        });
        let caller = OwnedUniqueName::try_from(":1.1").unwrap();
        let known = || {
            staged.shared.with(|state| {
                let live = state.live(&staged.id).unwrap();
                let folder = live.record.folder.as_ref().unwrap();
                (folder.in_step, live.synced.in_step_from)
            })
        };
        let documents = ["DOC".to_owned()];
        let choose = async |excluded: &[String]| {
            let chosen = running.apply_selection(&caller, &staged.id, excluded, &[], 0);
            assert_eq!(chosen.await.unwrap().result, SelectionResult::Applied);
        };
        choose(&documents).await;
        assert_eq!(known(), (Some(7), 0));
        choose(&[]).await;
        let drive = staged.drive.clone();
        let revision = staged
            .tree
            .read(drive, |tree| Ok(tree.status()?.revision))
            .await;
        assert_eq!(known(), (None, revision.unwrap()));
        staged.end().await;
    }

    /// The folders of the older one would go to the trash after all.
    #[tokio::test]
    async fn a_newer_choice_has_the_last_word_also_after_one_that_is_being_made() {
        let staged = crate::syncing::leaving::tests::Staged::new(&[]).await;
        let running = Running {
            shared: Arc::clone(&staged.shared),
        };
        let caller = OwnedUniqueName::try_from(":1.7").unwrap();
        let documents = ["DOC".to_owned()];
        let older = running.apply_selection(&caller, &staged.id, &documents, &[], 600);
        let older = older.await.unwrap().change.unwrap();
        // It cannot go on, and is not among those that wait any more.
        let setup = staged.shared.setups.lock().await;
        let (committed, newer) = tokio::join!(
            running.pending_change(&caller, &older, ChangeStep::Commit),
            async {
                while running
                    .pending_change(&caller, &older, ChangeStep::Hold)
                    .await
                    .is_ok()
                {
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
                let mut newer =
                    std::pin::pin!(running.apply_selection(&caller, &staged.id, &[], &[], 0));
                let early = tokio::time::timeout(Duration::from_millis(50), &mut newer).await;
                assert!(early.is_err());
                drop(setup);
                newer.await
            }
        );
        committed.unwrap();
        assert_eq!(newer.unwrap().result, SelectionResult::Applied);
        let left_out = staged
            .tree
            .chosen(
                staged.drive.clone(),
                Vec::new(),
                Vec::new(),
                Missing::PassedOver,
            )
            .await
            .unwrap()
            .before;
        assert!(left_out.is_empty(), "{left_out:?}");
        staged.end().await;
    }

    #[test]
    fn a_newer_preview_ends_the_one_before_it() {
        let caller = |n: u32| OwnedUniqueName::try_from(format!(":1.{n}")).unwrap();
        let mut previews = Previews::default();
        let (first, of_first) = previews.begin(&caller(1), "a");
        let (_, elsewhere) = previews.begin(&caller(1), "b");
        let (_, anothers) = previews.begin(&caller(2), "a");
        assert!(!of_first.is_cancelled());
        let (second, of_second) = previews.begin(&caller(1), "a");
        assert!(of_first.is_cancelled());
        // The older one, which ends now, is not the one that runs.
        previews.end(&caller(1), "a", first);
        assert_eq!(previews.running.len(), 3);
        previews.end(&caller(1), "a", second);
        assert_eq!(previews.running.len(), 2);
        assert!(!of_second.is_cancelled() && !elsewhere.is_cancelled());
        // Whoever chooses waits for no preview any more; those for others go on.
        let (_, of_third) = previews.begin(&caller(1), "a");
        previews.stop(&caller(1), "a");
        previews.stop(&caller(1), "a");
        assert!(of_third.is_cancelled() && !elsewhere.is_cancelled());
        assert_eq!(previews.running.len(), 2);
        previews.forget(&caller(1));
        assert!(elsewhere.is_cancelled() && !anothers.is_cancelled());
        assert_eq!(previews.running.len(), 1);
    }

    #[test]
    fn folders_are_chosen_only_while_the_folder_is_sound() {
        let mut live = Account::new(record(1));
        assert_eq!(not_now(&live.entry()), None);
        live.record.folder = Some(folder("/home/ada/OneDrive"));
        // Whatever keeps the account from syncing, the choice is taken and waits.
        live.record.paused = true;
        assert_eq!(not_now(&live.entry()), None);
        live.synced.running = true;
        live.synced.view = Some(Arc::new(view(State::Folder(FolderProblem::Missing))));
        assert_eq!(not_now(&live.entry()), Some(SelectionResult::FolderProblem));
        // As the account's state: the stop comes after what keeps its answer from being carried out.
        for (state, expected) in [
            (
                State::Folder(FolderProblem::Missing),
                SelectionResult::FolderProblem,
            ),
            (State::SafetyStop, SelectionResult::SafetyStop),
        ] {
            let mut now = view(state);
            now.stop = Some(stop(&["a"], 1));
            live.synced.view = Some(Arc::new(now));
            assert_eq!(not_now(&live.entry()), Some(expected));
        }
        live.tree.view().lasting = Some(TreeProblem::Database);
        assert_eq!(not_now(&live.entry()), None, "the database says it");
        live.tree.view().lasting = None;
        for state in [FolderState::Binding, FolderState::Again] {
            live.record.folder.as_mut().unwrap().state = state;
            assert_eq!(not_now(&live.entry()), Some(SelectionResult::SettingUp));
        }
    }

    #[test]
    fn only_folders_of_these_names_are_present() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("Work/2026")).unwrap();
        std::fs::write(dir.path().join("file"), "").unwrap();
        crate::testing::link(&dir.path().join("Work"), &dir.path().join("link"));
        let paths: Vec<Vec<String>> = [
            &["Work"][..],
            &["Work", "2026"],
            &["Work", "2027"],
            &["file"],
            &["link"],
            // Names of the drive are never a way out of the folder.
            &[".."],
            &["Work/2026"],
            &["/"],
        ]
        .iter()
        .map(|path| path.iter().map(|name| (*name).to_owned()).collect())
        .collect();
        assert_eq!(present(dir.path(), &paths), 2);
    }

    #[test]
    fn a_disk_that_does_not_answer_leaves_things_unknown() {
        let busy: Result<u8, _> = Err(DaemonError::Busy(String::new()));
        assert_eq!(known_in_time(busy), Ok(None));
        assert_eq!(known_in_time(Ok(1)), Ok(Some(1)));
        let failed: Result<u8, _> = Err(DaemonError::Failed("no".to_owned()));
        assert!(known_in_time(failed).is_err());
    }
}
