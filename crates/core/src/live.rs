//! Accounts and `SharePoint` libraries as they live in this run, and what both have in common (ARCHITECTURE §5,
//! "SharePoint libraries").
//!
//! - **[`Live`] is what both are:** a drive with a name, a sync folder, a state database, a change feed and an engine.
//! - **[`Account`] is that with a sign-in:** who it is, its client, the password store, the storage, a drive that was
//!   replaced. An account's own drive is what its [`Live`] syncs.
//! - **[`Library`] is that below an account,** whose sign-in it uses. It keeps no copy of anything of its account.
//! - **[`Entry`] is one of the two to look at,** together with the account whose sign-in it uses: what the window is told
//!   is worked out from both. Whatever takes "the id of an account" in the interface looks for an entry; only what is
//!   about the sign-in, the storage or the name looks for an account.

use std::{
    fmt,
    ops::{Deref, DerefMut},
    sync::Arc,
    time::{Duration, Instant},
};

use asya_drive_engine::UploadProblem;
use asya_drive_ipc::types::{
    Access, AccountDetails, AccountKind, AccountProblem, AccountState, AccountStorage,
    AccountSummary, PermissionAccess, StatusReason, StorageError, StorageLevel,
};
use serde::Serialize;
use tokio::sync::{Notify, watch};

use crate::{
    account::Secrets,
    cancel::Cancel,
    errors,
    file::{
        AccountRecord, LeftPrompts, MAX_OTHER_CLIENT_IDS, Pending, SignedInAt, SignedOutRecord,
        StoredStorage, TreeNoticeRecord,
    },
    libraries::{LibraryRecord, StartsWith, Writing},
    provider::{ClientId, Drive, DriveWords, Identity, Service, Session},
    sites::Permission,
    status::{self, Facts, StoreBlock},
    syncing::{AccountSync, Synced, issues, record::FolderRecord},
    tree::AccountTree,
};

/// What is kept between runs of an account and of a library alike.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Record {
    /// 32 hexadecimal digits, random, never reused.
    pub(crate) id: String,
    /// The name shown; of a library its site's and its own.
    pub(crate) name: String,
    /// See [`AccountRecord::database_id`].
    pub(crate) database_id: Option<String>,
    /// See [`AccountRecord::tree_notice`].
    pub(crate) tree_notice: Option<TreeNoticeRecord>,
    /// Its sync folder; `None` until the user finished the setup.
    pub(crate) folder: Option<FolderRecord>,
    /// The user paused syncing this one. A library is held by its account's pause too: [`Entry::is_paused`].
    pub(crate) paused: bool,
}

/// Without the name, which of a library is its site's title.
impl fmt::Debug for Record {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Record")
            .field("id", &self.id)
            .field("has_folder", &self.folder.is_some())
            .field("paused", &self.paused)
            .field("tree_notice", &self.tree_notice)
            .finish_non_exhaustive()
    }
}

/// What an account and a library have in common, in this run.
#[derive(Debug)]
pub(crate) struct Live {
    pub(crate) record: Record,
    /// An account: it is being signed out. A library: its syncing is being ended for good.
    pub(crate) signing_out: bool,
    /// Its tasks, while they run.
    pub(crate) runtime: Option<Runtime>,
    /// Its folder tree. One for as long as it exists: the state database can be open only once.
    pub(crate) tree: Arc<AccountTree>,
    /// The handles of its sync engine: one for as long as it exists, as there is one engine at a time.
    pub(crate) sync: Arc<AccountSync>,
    /// What the engine last said.
    pub(crate) synced: Synced,
    /// The user lets large files go on a metered network, until they are done.
    pub(crate) anyway: bool,
    /// When `CheckNow` last woke it: the 30-second gap counts from it as well.
    pub(crate) last_wake: Option<Instant>,
    /// When `RetrySyncIssues` last had the engine try again: the same gap counts from it.
    pub(crate) last_retry: Option<Instant>,
}

impl Live {
    fn new(record: Record, service: Service) -> Self {
        Self {
            record,
            signing_out: false,
            runtime: None,
            tree: Arc::new(AccountTree::new(service.hash())),
            sync: Arc::default(),
            synced: Synced::default(),
            anyway: false,
            last_wake: None,
            last_retry: None,
        }
    }

    /// The network is there again, or the computer woke up: the engine asks the drive now, and unless the provider asked
    /// to wait (`may_ask`), a rest of the change feed goes on.
    fn look_again(&self, may_ask: bool) {
        if let Some(runtime) = self.runtime.as_ref().filter(|_| may_ask) {
            runtime.feed_soon.notify_one();
        }
        self.sync.look();
    }
}

/// The handles of the tasks of an account or a library.
#[derive(Debug, Clone)]
pub(crate) struct Runtime {
    /// Wakes the account's task for a check now; a library has its account's.
    pub(crate) wake: Arc<Notify>,
    /// Wakes the change feed for a look now.
    pub(crate) feed_wake: Arc<Notify>,
    /// Ends the change feed's wait between two rounds; no rest, and no wait for Microsoft.
    pub(crate) feed_soon: Arc<Notify>,
    /// The session the change feed and the engine may use: there once its identity check passed, gone when the
    /// account's task gives it up.
    pub(crate) session: Arc<watch::Sender<Option<Session>>>,
    /// The same for the account's libraries, which a replaced drive of its own does not concern. Of a library it is
    /// its `session`.
    pub(crate) of_libraries: Arc<watch::Sender<Option<Session>>>,
    /// Stops the tasks, and the account's writer of rotated sign-ins.
    pub(crate) stop: Cancel,
}

impl Runtime {
    pub(crate) fn new() -> Self {
        Self {
            wake: Arc::default(),
            feed_wake: Arc::default(),
            feed_soon: Arc::default(),
            session: Arc::new(watch::Sender::new(None)),
            of_libraries: Arc::new(watch::Sender::new(None)),
            stop: Cancel::new(),
        }
    }

    /// That of a library of the account with this one: a feed and an engine of its own, with the account's session. It
    /// has a stop of its own, which whoever stops the account's cancels as well.
    pub(crate) fn of_library(&self) -> Self {
        Self {
            wake: Arc::clone(&self.wake),
            session: Arc::clone(&self.of_libraries),
            of_libraries: Arc::clone(&self.of_libraries),
            ..Self::new()
        }
    }
}

/// What is kept between runs of an account alone.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct SignIn {
    /// See [`AccountRecord::provider`].
    provider: String,
    /// See [`AccountRecord::identity`].
    pub(crate) identity: Identity,
    /// See [`AccountRecord::client_id`].
    pub(crate) client_id: ClientId,
    /// See [`AccountRecord::other_client_ids`].
    pub(crate) other_client_ids: Vec<ClientId>,
    /// See [`AccountRecord::project`].
    pub(crate) project: Option<String>,
    /// See [`AccountRecord::signed_in`].
    pub(crate) signed_in: Option<SignedInAt>,
    /// See [`AccountRecord::prompts`].
    pub(crate) prompts: Vec<LeftPrompts>,
    /// See [`AccountRecord::signed_out`].
    pub(crate) signed_out: Option<SignedOutRecord>,
    /// See [`AccountRecord::storage`].
    pub(crate) storage: Option<StoredStorage>,
    /// See [`AccountRecord::replaced_drives`].
    pub(crate) replaced_drives: Vec<String>,
    /// See [`AccountRecord::replaced_by`].
    pub(crate) replaced_by: Option<Identity>,
    /// See [`AccountRecord::pending`].
    pub(crate) pending: Option<Pending>,
}

/// Without who it is, the ids of the drives and what a provider said.
impl fmt::Debug for SignIn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SignIn")
            .field("provider", &self.provider)
            .field("signed_in", &self.signed_in)
            .field("is_signed_out", &self.signed_out.is_some())
            .field("is_replaced", &self.replaced_by.is_some())
            .field("pending", &self.pending)
            .finish_non_exhaustive()
    }
}

impl SignIn {
    /// Notes that the stored sign-in is of `client`, whatever was known before. The other ids are over, but
    /// while a prompt of the store's is left that may still put one of their sign-ins in its place
    /// ([`crate::account`]). Returns whether the account had another client.
    pub(crate) fn settle_client(&mut self, client: ClientId) -> bool {
        let former = std::mem::replace(&mut self.client_id, client);
        let changed = former != self.client_id;
        if self.prompts.is_empty() {
            self.other_client_ids.clear();
        } else if changed {
            let settled = &self.client_id;
            self.other_client_ids.retain(|other| other != settled);
            self.other_client_ids.insert(0, former);
            self.other_client_ids.truncate(MAX_OTHER_CLIENT_IDS);
        }
        changed
    }
}

/// One account in this run.
#[derive(Debug)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each is a fact of its own about the account"
)]
pub(crate) struct Account {
    /// What it has in common with a library, for its own drive.
    pub(crate) live: Live,
    /// The rest of what is kept between runs.
    pub(crate) own: SignIn,
    /// Why the password store cannot give its sign-in, when it cannot.
    pub(crate) block: Option<StoreBlock>,
    /// The password store answered and holds no sign-in for it (in this run only: it may come
    /// back, with the keyring that holds it set as the default again).
    pub(crate) token_missing: bool,
    /// What the password store said, as the text behind **Show details**, while `block` or
    /// `token_missing` holds.
    pub(crate) store_details: Option<String>,
    /// A check runs now.
    pub(crate) checking: bool,
    /// When the last check ended.
    pub(crate) last_check: Option<Instant>,
    /// The provider asked to wait until then (throttled): no check is made sooner, on request or
    /// not.
    pub(crate) retry_at: Option<Instant>,
    /// A rotated sign-in cannot be stored without a prompt of the password store, which
    /// background work never shows: it waits for the user to unlock (shown as a locked keyring).
    /// The writer (by its number) that waits; `None` when none does.
    pub(crate) writes_blocked: Option<u64>,
    /// Why the last check of the storage failed (offline, throttled, the provider's error).
    pub(crate) last_error: Option<StorageError>,
    /// The Google Drive API is off for the user's project, as the last check found: nothing of the
    /// drive can be read, though the sign-in is good.
    pub(crate) api_off: bool,
    /// The session that knows its newest refresh token, which the password store may not have yet. The
    /// next one takes over from it, and only then is put here in its place; it outlives the task. `None`
    /// once the account is signed out, and before the first one was loaded.
    pub(crate) last_session: Option<Session>,
    /// The refresh tokens of the session its task has, which no error may show.
    pub(crate) secrets: Option<Secrets>,
    /// The permissions that only an administrator can give it, as the sign-in for them said.
    pub(crate) approvals: Approvals,
}

/// The permissions whose own sign-in ended with "an administrator has to approve it", each with the text behind
/// **Show details**. In this run only.
///
/// Asked without a browser afterwards, Microsoft may say no more than that nobody agreed to it. Whoever took that for
/// the whole answer would send the user back to the browser, where it ends in the same way.
#[derive(Default)]
pub(crate) struct Approvals {
    sites: Option<String>,
    uploads: Option<String>,
}

/// Without the texts, which are Microsoft's.
impl fmt::Debug for Approvals {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Approvals")
            .field("sites", &self.sites.is_some())
            .field("uploads", &self.uploads.is_some())
            .finish()
    }
}

impl Approvals {
    fn of(&mut self, permission: Permission) -> &mut Option<String> {
        match permission {
            Permission::Sites => &mut self.sites,
            Permission::Uploads => &mut self.uploads,
        }
    }

    pub(crate) fn keep(&mut self, permission: Permission, details: String) {
        *self.of(permission) = Some(details);
    }

    pub(crate) fn forget(&mut self, permission: Permission) {
        *self.of(permission) = None;
    }

    /// The account was signed in again, for `permission` or as always: that one is agreed to then, and after the usual
    /// sign-in, which may be with another client, nothing is known of either.
    pub(crate) fn signed_in(&mut self, permission: Option<Permission>) {
        match permission {
            Some(permission) => self.forget(permission),
            None => *self = Self::default(),
        }
    }

    /// The details of the sign-in that said it, when only an administrator can give `permission`.
    pub(crate) fn needed(&self, permission: Permission) -> Option<&str> {
        match permission {
            Permission::Sites => self.sites.as_deref(),
            Permission::Uploads => self.uploads.as_deref(),
        }
    }
}

/// An account is all that a library is, and has a sign-in besides.
impl Deref for Account {
    type Target = Live;

    fn deref(&self) -> &Live {
        &self.live
    }
}

impl DerefMut for Account {
    fn deref_mut(&mut self) -> &mut Live {
        &mut self.live
    }
}

impl Account {
    pub(crate) fn new(record: AccountRecord) -> Self {
        // Every field by its name: one that is added later is not forgotten.
        let AccountRecord {
            id,
            provider,
            name,
            identity,
            client_id,
            other_client_ids,
            project,
            signed_in,
            prompts,
            signed_out,
            storage,
            database_id,
            tree_notice,
            replaced_drives,
            folder,
            paused,
            replaced_by,
            pending,
        } = record;
        let common = Record {
            id,
            name,
            database_id,
            tree_notice,
            folder,
            paused,
        };
        Self {
            live: Live::new(common, identity.service()),
            own: SignIn {
                provider,
                identity,
                client_id,
                other_client_ids,
                project,
                signed_in,
                prompts,
                signed_out,
                storage,
                replaced_drives,
                replaced_by,
                pending,
            },
            block: None,
            token_missing: false,
            store_details: None,
            checking: false,
            last_check: None,
            retry_at: None,
            writes_blocked: None,
            last_error: None,
            api_off: false,
            last_session: None,
            secrets: None,
            approvals: Approvals::default(),
        }
    }

    /// The account as the account file keeps it.
    pub(crate) fn to_record(&self) -> AccountRecord {
        let Record {
            id,
            name,
            database_id,
            tree_notice,
            folder,
            paused,
        } = self.live.record.clone();
        let SignIn {
            provider,
            identity,
            client_id,
            other_client_ids,
            project,
            signed_in,
            prompts,
            signed_out,
            storage,
            replaced_drives,
            replaced_by,
            pending,
        } = self.own.clone();
        AccountRecord {
            id,
            provider,
            name,
            identity,
            client_id,
            other_client_ids,
            project,
            signed_in,
            prompts,
            signed_out,
            storage,
            database_id,
            tree_notice,
            replaced_drives,
            folder,
            paused,
            replaced_by,
            pending,
        }
    }

    /// The account to look at.
    pub(crate) fn entry(&self) -> Entry<'_> {
        Entry {
            live: &self.live,
            account: self,
            library: None,
        }
    }

    pub(crate) fn service(&self) -> Service {
        self.own.identity.service()
    }

    /// Whether the window may see it: not while it is being added.
    pub(crate) fn visible(&self) -> bool {
        self.own.pending != Some(Pending::Adding)
    }

    /// Whether its task may run: not while it is being added or signed out.
    pub(crate) fn startable(&self) -> bool {
        !self.live.signing_out && self.own.pending.is_none()
    }

    /// Whether it can have libraries at all: only an organisation has sites.
    pub(crate) fn may_have_libraries(&self) -> bool {
        self.own.identity.kind() == AccountKind::Work
    }

    pub(crate) fn facts(&self) -> Facts {
        Facts {
            block: self
                .block
                .or(self.writes_blocked.map(|_| StoreBlock::Locked)),
            signed_out: self
                .own
                .signed_out
                .as_ref()
                .map(|signed_out| signed_out.reason.reason())
                .or(self.token_missing.then_some(StatusReason::Missing)),
        }
    }

    pub(crate) fn storage(&self) -> AccountStorage {
        let stored = self.own.storage.as_ref();
        AccountStorage {
            used: stored.and_then(|storage| storage.used),
            total: stored.and_then(|storage| storage.total),
            used_in_drive: stored.and_then(|storage| storage.used_in_drive),
            used_in_trash: stored.and_then(|storage| storage.used_in_trash),
            level: stored.map_or(StorageLevel::Normal, status::level),
            updated_at: stored.map(|storage| storage.checked_at),
            checking: self.checking,
            last_error: status::storage_blocked(self.facts())
                .or(self
                    .own
                    .replaced_by
                    .is_some()
                    .then_some(StorageError::DriveReplaced))
                .or(self.last_error),
        }
    }

    /// Records what the password store said when the sign-in was needed: `block` (`None`: it
    /// holds no sign-in for the account), with the text behind **Show details**.
    pub(crate) fn store_refused(&mut self, block: Option<StoreBlock>, details: String) {
        self.token_missing = block.is_none();
        self.block = block;
        self.store_details = Some(details);
    }

    /// The password store gave the sign-in.
    pub(crate) fn store_answered(&mut self) {
        self.token_missing = false;
        self.block = None;
        self.store_details = None;
    }

    /// Whether the account's task may be woken for a check at `now`, for any caller's request:
    /// not while a check runs, nor when the last check or wake-up was less than `gap` ago, nor
    /// before the time the provider asked to wait for (throttled). However often it is asked, the
    /// task wakes at most once per gap.
    pub(crate) fn may_check(&self, now: Instant, gap: Duration) -> bool {
        !self.checking
            && !is_recent(self.last_check, now, gap)
            && !is_recent(self.last_wake, now, gap)
            && self.may_ask(now)
    }

    /// The provider did not ask to wait beyond `now`.
    pub(crate) fn may_ask(&self, now: Instant) -> bool {
        self.retry_at.is_none_or(|at| now >= at)
    }

    /// Wakes the account's task for a check, when it has one; with `changes`, its change feed too,
    /// which ends a rest of the feed: only for what the user asked for.
    pub(crate) fn wake(&mut self, now: Instant, changes: bool) {
        if let Some(runtime) = &self.live.runtime {
            self.live.last_wake = Some(now);
            runtime.wake.notify_one();
            if changes {
                runtime.feed_wake.notify_one();
            }
        }
    }

    /// The network is there again, or the computer woke up: whatever waits for the drive asks it now,
    /// but never before the time the provider asked to wait for, and a rest of the feed goes on.
    pub(crate) fn go_on(&mut self, now: Instant) {
        let may_ask = self.may_ask(now);
        if may_ask {
            self.wake(now, false);
        }
        self.live.look_again(may_ask);
    }

    /// Takes the account's identity as the provider gives it now; whether it has another drive. With a
    /// sync folder another drive is only noted: a folder is never compared with a drive it was not
    /// synced with before the user said so.
    ///
    /// A sign-in while the Google Drive API was off says nothing of the drive, which stays as it is
    /// known then.
    pub(crate) fn set_identity(&mut self, identity: Identity) -> bool {
        if identity.drive_id().is_none() {
            return false;
        }
        if self.record.folder.is_some() {
            if !self.own.identity.same_account(&identity) {
                self.own.replaced_by = Some(identity);
                return false;
            }
            self.own.replaced_by = None;
        }
        self.take_drive(identity)
    }

    /// Takes `identity`, whatever its drive; whether that is another one.
    pub(crate) fn take_drive(&mut self, identity: Identity) -> bool {
        let old = self.own.identity.drive_id().map(str::to_owned);
        let moved = identity.drive_id() != old.as_deref();
        self.own.identity = identity;
        if moved {
            let new = self.own.identity.drive_id();
            let replaced = &mut self.own.replaced_drives;
            replaced.retain(|drive| Some(drive.as_str()) != new && Some(drive) != old.as_ref());
            replaced.extend(old);
            self.live.tree.drive_changed();
        }
        moved
    }
}

fn is_recent(at: Option<Instant>, now: Instant, gap: Duration) -> bool {
    at.is_some_and(|at| now.saturating_duration_since(at) < gap)
}

/// Why a library cannot be reached though its account can (DESIGN §22.7). Nothing is deleted for it, and it is looked for
/// again by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OutOfReach {
    /// `403`: the user may not open it.
    NoAccess,
    /// `404`: it is gone, or the user may not see it; `SharePoint` does not say which.
    NotFound,
}

/// One `SharePoint` library in this run.
pub(crate) struct Library {
    /// What it has in common with an account.
    pub(crate) live: Live,
    /// The id of the account it belongs to. It never changes.
    pub(crate) account: String,
    /// See [`LibraryRecord::drive_id`]. It never changes.
    pub(crate) drive_id: String,
    /// See [`LibraryRecord::address`].
    pub(crate) address: Option<String>,
    /// See [`LibraryRecord::site`].
    pub(crate) site: Option<String>,
    /// The library's own title; `live.record.name` is the site's with it.
    pub(crate) title: String,
    /// See [`LibraryRecord::starts_with`].
    pub(crate) starts_with: Option<StartsWith>,
    /// See [`LibraryRecord::writing`].
    pub(crate) writing: Writing,
    /// See [`LibraryRecord::tries_again`].
    pub(crate) tries_again: bool,
    /// See [`LibraryRecord::read_only_since`].
    pub(crate) read_only_since: Option<i64>,
    /// What the drive last answered, in this run, when that was no library.
    pub(crate) out_of_reach: Option<OutOfReach>,
}

/// Without its titles, its address and its drive's id.
impl fmt::Debug for Library {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Library")
            .field("live", &self.live)
            .field("account", &self.account)
            .field("writing", &self.writing)
            .field("out_of_reach", &self.out_of_reach)
            .finish_non_exhaustive()
    }
}

impl Library {
    pub(crate) fn new(record: LibraryRecord) -> Self {
        let shown = record.shown_name();
        let LibraryRecord {
            id,
            account,
            drive_id,
            address,
            site,
            name,
            starts_with,
            writing,
            tries_again,
            read_only_since,
            database_id,
            tree_notice,
            folder,
            paused,
        } = record;
        let common = Record {
            id,
            name: shown,
            database_id,
            tree_notice,
            folder,
            paused,
        };
        Self {
            live: Live::new(common, Service::OneDrive),
            account,
            drive_id,
            address,
            site,
            title: name,
            starts_with,
            writing,
            tries_again,
            read_only_since,
            out_of_reach: None,
        }
    }

    /// The library as the account file keeps it.
    pub(crate) fn to_record(&self) -> LibraryRecord {
        let Record {
            id,
            name: _,
            database_id,
            tree_notice,
            folder,
            paused,
        } = self.live.record.clone();
        LibraryRecord {
            id,
            account: self.account.clone(),
            drive_id: self.drive_id.clone(),
            address: self.address.clone(),
            site: self.site.clone(),
            name: self.title.clone(),
            starts_with: self.starts_with.clone(),
            writing: self.writing,
            tries_again: self.tries_again,
            read_only_since: self.read_only_since,
            database_id,
            tree_notice,
            folder,
            paused,
        }
    }

    /// Whether the user's request for a look at `now` is made: at most once per `gap`.
    pub(crate) fn may_look(&self, now: Instant, gap: Duration) -> bool {
        !is_recent(self.live.last_wake, now, gap)
    }

    /// Has the change feed look now, also when it rests: for what the user asked for.
    pub(crate) fn look(&mut self, now: Instant) {
        if let Some(runtime) = &self.live.runtime {
            self.live.last_wake = Some(now);
            runtime.feed_wake.notify_one();
        }
    }

    /// See [`Account::go_on`]; `may_ask`: its account may.
    pub(crate) fn go_on(&self, may_ask: bool) {
        self.live.look_again(may_ask);
    }
}

/// An account or a library to look at, with the account whose sign-in it uses.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Entry<'a> {
    pub(crate) live: &'a Live,
    /// The account; of a library the one it is below.
    pub(crate) account: &'a Account,
    /// The library, when it is one.
    pub(crate) library: Option<&'a Library>,
}

impl Deref for Entry<'_> {
    type Target = Live;

    fn deref(&self) -> &Live {
        self.live
    }
}

impl<'a> Entry<'a> {
    /// The service it is a drive of.
    pub(crate) fn service(&self) -> Service {
        self.account.service()
    }

    /// What people read of its drive.
    pub(crate) fn words(&self) -> DriveWords {
        self.service().words(self.library.is_some())
    }

    /// The id of its drive, once it is known.
    pub(crate) fn drive_id(&self) -> Option<&'a str> {
        match self.library {
            Some(library) => Some(&library.drive_id),
            None => self.account.own.identity.drive_id(),
        }
    }

    /// Its drive as `session`, its account's, reaches it.
    pub(crate) fn reached(&self, session: &Session) -> Option<Drive> {
        match self.library {
            Some(library) => session.library(&library.drive_id),
            None => session.drive(&self.account.own.identity),
        }
    }

    /// The folder it syncs.
    pub(crate) fn folder(&self) -> Option<&'a FolderRecord> {
        self.live.record.folder.as_ref()
    }

    /// Whether the window may see it.
    pub(crate) fn visible(&self) -> bool {
        self.account.visible()
    }

    /// Whether its tasks may run.
    pub(crate) fn startable(&self) -> bool {
        self.account.startable() && !self.live.signing_out
    }

    pub(crate) fn facts(&self) -> Facts {
        self.account.facts()
    }

    /// The user paused it, or the account above it.
    pub(crate) fn is_paused(&self) -> bool {
        self.live.record.paused || self.account.live.record.paused
    }

    /// It is a library whose account is paused, whatever it was set to itself.
    pub(crate) fn is_paused_with_account(&self) -> bool {
        self.library.is_some() && self.account.live.record.paused
    }

    /// It is a library that waits until its account is signed in again, or its sign-in can be read.
    pub(crate) fn waits_for_account(&self) -> bool {
        let facts = self.facts();
        self.library.is_some() && (facts.signed_out.is_some() || facts.block.is_some())
    }

    /// Its own drive was replaced by another one. That of its account does not concern a library.
    pub(crate) fn is_replaced(&self) -> bool {
        self.replaced_by().is_some()
    }

    /// The identity with the drive in the place of its own.
    pub(crate) fn replaced_by(&self) -> Option<&'a Identity> {
        let own = &self.account.own;
        own.replaced_by.as_ref().filter(|_| self.library.is_none())
    }

    /// Why the library cannot be reached though its account can, as its change feed knows it. No engine runs then.
    pub(crate) fn out_of_reach(&self) -> Option<OutOfReach> {
        self.library.and_then(|library| library.out_of_reach)
    }

    /// The same for the user: also what the engine found out just before the change feed.
    pub(crate) fn shown_out_of_reach(&self) -> Option<OutOfReach> {
        let library = self.library?;
        library
            .out_of_reach
            .or_else(|| library.live.synced.out_of_reach())
    }

    pub(crate) fn summary(&self) -> AccountSummary {
        let identity = &self.account.own.identity;
        AccountSummary {
            id: self.live.record.id.clone(),
            name: self.live.record.name.clone(),
            provider: identity.service().id().to_owned(),
            kind: identity.kind(),
            email: identity.email().to_owned(),
            state: self.status().state,
            setup_finished: self.live.record.folder.is_some(),
        }
    }

    /// What stands behind the state shown (DESIGN §5.4).
    pub(crate) fn problem(&self) -> AccountProblem {
        let own = &self.account.own;
        let shown = self.status();
        let reason = shown.reason;
        let details = match shown.state {
            AccountState::SignedOut if reason != Some(StatusReason::Missing) => {
                let signed_out = own.signed_out.as_ref();
                signed_out.and_then(|signed_out| signed_out.details.clone())
            }
            AccountState::KeyringLocked if self.account.block.is_none() => {
                Some(errors::renewed_sign_in_waits())
            }
            AccountState::KeyringLocked
            | AccountState::SignedOut
            | AccountState::SecretStoreMissing
            | AccountState::NoDefaultKeyring => self.account.store_details.clone(),
            _ => self.live.sync_details(),
        };
        let needs_consent = reason == Some(StatusReason::AdminConsentRequired);
        AccountProblem {
            details,
            organisation: own.identity.organisation().map(str::to_owned),
            admin_consent_address: needs_consent
                .then(|| own.identity.admin_consent_address(&own.client_id))
                .flatten(),
            project: own.project.clone(),
            uploads: self.uploads(),
        }
    }

    /// What is in the way of the permission that large files wait for (DESIGN §22.12).
    fn uploads(&self) -> Option<PermissionAccess> {
        let own = &self.account.own;
        let (problem, said) = issues::uploads(&self.live.synced.filed)?;
        let access = match problem {
            UploadProblem::NotAgreed => Access::ConsentMissing,
            UploadProblem::AdminApproval => Access::AdminApproval,
            UploadProblem::NotRegistered => Access::NotRegistered,
            UploadProblem::Blocked => Access::Blocked,
            // Nobody could be told who can do something.
            _ => return None,
        };
        let details = problem.code().map(|code| match said {
            Some(said) => format!("Asya Drive error: {code}\n{said}"),
            None => format!("Asya Drive error: {code}"),
        });
        // The sign-in for it said more than the upload was told.
        let refused = self.account.approvals.needed(Permission::Uploads);
        let (access, details) = match refused.filter(|_| access == Access::ConsentMissing) {
            Some(said) => (Access::AdminApproval, Some(said.to_owned())),
            None => (access, details),
        };
        Some(PermissionAccess {
            access,
            own_client: !own.client_id.is_builtin(),
            consent_address: (access == Access::AdminApproval)
                .then(|| own.identity.uploads_consent_address(&own.client_id))
                .flatten(),
            details,
        })
    }

    pub(crate) fn details(&self) -> AccountDetails {
        let client = &self.account.own.client_id;
        AccountDetails {
            client_id: client.to_string(),
            builtin_client_id: client.is_builtin(),
            path: self.folder().map(|folder| folder.path.clone()),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use super::*;
    use crate::{
        file::{
            SignedOut,
            tests::{client, google_record, left, record},
        },
        libraries::tests::library,
        provider::google_identity,
        syncing::record::tests::folder,
    };

    /// What is read from the account file is what is written into it.
    #[test]
    fn a_record_comes_back_as_it_was() {
        let mut account = record(1);
        account.other_client_ids = vec![client(2)];
        account.project = Some("project-1".to_owned());
        account.signed_in = Some(SignedInAt { at: 5, ends: None });
        account.prompts = vec![left(7, 2)];
        account.signed_out = Some(SignedOutRecord::new(SignedOut::Ended, "x"));
        account.database_id = Some("a".repeat(32));
        account.replaced_drives = vec!["b!old".to_owned()];
        account.folder = Some(folder("/home/ada/Example"));
        account.paused = true;
        account.replaced_by = Some(record(2).identity);
        account.pending = Some(Pending::Adding);
        assert_eq!(Account::new(account.clone()).to_record(), account);

        let mut library = library(1, &account);
        library.writing = Writing::CheckOut;
        library.tries_again = true;
        library.read_only_since = Some(7);
        library.database_id = Some("b".repeat(32));
        library.folder = Some(folder("/home/ada/Team - Plans"));
        library.paused = true;
        let live = Library::new(library.clone());
        assert_eq!(live.live.record.name, library.shown_name());
        assert_eq!(live.to_record(), library);
    }

    /// The window offers another way out of each, so it is told which it is, and never one that nobody knows.
    #[test]
    fn what_large_files_wait_for_is_told_with_who_can_change_it() {
        let mut live = Account::new(record(1));
        assert_eq!(live.entry().problem().uploads, None);
        let mut waits = |problem| {
            let mut issue = issues::tests::issue("upload_permission", "Films/a.mkv", 5, None);
            issue.uploads = problem;
            issue.detail = Some("Not allowed.".to_owned());
            live.synced.filed = Arc::new(issues::file(&[issue], &[], 0));
            live.entry().problem().uploads
        };
        for (problem, access, code) in [
            (
                UploadProblem::NotAgreed,
                Access::ConsentMissing,
                "upload_consent_missing",
            ),
            (
                UploadProblem::AdminApproval,
                Access::AdminApproval,
                "upload_admin_approval_required",
            ),
            (
                UploadProblem::NotRegistered,
                Access::NotRegistered,
                "upload_permission_not_registered",
            ),
            (
                UploadProblem::Blocked,
                Access::Blocked,
                "upload_blocked_by_policy",
            ),
        ] {
            let told = waits(Some(problem)).unwrap();
            assert_eq!(told.access, access);
            assert_eq!(
                told.consent_address.is_some(),
                access == Access::AdminApproval
            );
            let details = format!("Asya Drive error: {code}\nNot allowed.");
            assert_eq!(told.details, Some(details));
        }
        assert_eq!(waits(Some(UploadProblem::NotKnown)), None);
        assert_eq!(waits(None), None);
    }

    /// The upload hears "nobody agreed to it" also after the sign-in heard that only an administrator can.
    #[test]
    fn what_the_sign_in_for_large_files_was_told_is_not_forgotten() {
        let mut live = Account::new(record(1));
        let mut issue = issues::tests::issue("upload_permission", "Films/a.mkv", 5, None);
        issue.uploads = Some(UploadProblem::NotAgreed);
        live.synced.filed = Arc::new(issues::file(&[issue.clone()], &[], 0));
        let access = |live: &Account| live.entry().problem().uploads.unwrap().access;

        live.approvals.keep(Permission::Sites, "other".to_owned());
        assert_eq!(access(&live), Access::ConsentMissing);
        live.approvals.keep(Permission::Uploads, "said".to_owned());
        let told = live.entry().problem().uploads.unwrap();
        assert_eq!(told.access, Access::AdminApproval);
        assert!(told.consent_address.unwrap().contains("MyFiles.Write"));
        assert_eq!(told.details.as_deref(), Some("said"));
        assert!(!format!("{:?}", live.approvals).contains("said"));

        // Of another reason the upload knows more.
        issue.uploads = Some(UploadProblem::Blocked);
        live.synced.filed = Arc::new(issues::file(&[issue.clone()], &[], 0));
        assert_eq!(access(&live), Access::Blocked);
        issue.uploads = Some(UploadProblem::NotAgreed);
        live.synced.filed = Arc::new(issues::file(&[issue], &[], 0));

        live.approvals.signed_in(Some(Permission::Sites));
        assert_eq!(live.approvals.needed(Permission::Sites), None);
        assert_eq!(access(&live), Access::AdminApproval);
        live.approvals.signed_in(None);
        assert_eq!(access(&live), Access::ConsentMissing);
    }

    /// A library is synced with its own drive and has the sign-in of its account.
    #[test]
    fn a_library_has_its_own_drive_and_its_accounts_sign_in() {
        let mut account = Account::new(record(1));
        let mut library = Library::new(library(1, &record(1)));
        library.live.record.folder = Some(folder("/home/ada/Team - Plans"));
        let at = |account: &Account, library: &Library| {
            let entry = Entry {
                live: &library.live,
                account,
                library: Some(library),
            };
            (entry.status().state, entry.wish().may_run)
        };
        let entry = Entry {
            live: &library.live,
            account: &account,
            library: Some(&library),
        };
        assert_eq!(entry.drive_id(), Some("b!library1"));
        assert_eq!(entry.wish().drive, "b!library1");
        assert_eq!(entry.summary().name, "Team - Plans 1");
        assert_eq!(at(&account, &library), (AccountState::GettingReady, true));

        // Another drive in the place of the account's own is nothing to it, and neither is that drive's folder.
        account.own.replaced_by = Some(record(2).identity);
        assert_eq!(at(&account, &library), (AccountState::GettingReady, true));
        account.own.replaced_by = None;

        // The account's pause holds it, and leaves its own as it is.
        account.live.record.paused = true;
        assert_eq!(at(&account, &library), (AccountState::Paused, false));
        assert!(!library.to_record().paused);
        account.live.record.paused = false;
        library.live.record.paused = true;
        assert_eq!(at(&account, &library), (AccountState::Paused, false));
        library.live.record.paused = false;

        account.own.signed_out = Some(SignedOutRecord::new(SignedOut::Ended, "x"));
        assert_eq!(at(&account, &library), (AccountState::SignedOut, false));
        account.own.signed_out = None;

        // It ends alone, and with its account.
        library.live.signing_out = true;
        assert!(!at(&account, &library).1 && account.entry().startable());
        library.live.signing_out = false;
        account.live.signing_out = true;
        assert!(!at(&account, &library).1);
        account.live.signing_out = false;

        library.out_of_reach = Some(OutOfReach::NoAccess);
        assert_eq!(at(&account, &library), (AccountState::Waiting, false));
    }

    #[test]
    fn the_runtime_of_a_library_ends_alone_and_has_the_accounts_session() {
        let of_account = Runtime::new();
        let of_library = of_account.of_library();
        assert!(Arc::ptr_eq(&of_library.wake, &of_account.wake));
        assert!(Arc::ptr_eq(&of_library.session, &of_account.of_libraries));
        assert!(!Arc::ptr_eq(&of_library.feed_wake, &of_account.feed_wake));
        assert!(!Arc::ptr_eq(&of_library.feed_soon, &of_account.feed_soon));
        of_library.stop.cancel();
        assert!(!of_account.stop.is_cancelled());
    }

    #[test]
    fn a_problem_belongs_to_the_state_shown() {
        let mut live = Account::new(record(1));
        let organisation = Some("Example".to_owned());
        let nothing = AccountProblem {
            organisation: organisation.clone(),
            ..AccountProblem::default()
        };
        assert_eq!(live.entry().problem(), nothing);

        live.own.signed_out = Some(SignedOutRecord::new(
            SignedOut::Ended,
            "Asya Drive error: sign_in_again\nCodes: AADSTS700082\n",
        ));
        let problem = live.entry().problem();
        assert_eq!(
            problem.details.as_deref(),
            Some("Asya Drive error: sign_in_again\nCodes: AADSTS700082\n")
        );
        assert_eq!(problem.admin_consent_address, None);

        // Only for this reason, built from the account's tenant and its client id.
        live.own.signed_out = Some(SignedOutRecord::new(SignedOut::AdminConsentRequired, "x"));
        let problem = live.entry().problem();
        assert_eq!(problem.organisation, organisation);
        let address = problem.admin_consent_address.unwrap();
        assert!(
            address.starts_with(
                "https://login.microsoftonline.com/11111111-2222-3333-4444-555555555555/"
            ) && address.contains(&live.own.client_id.to_string()),
            "{address}"
        );

        // The password store's state is shown first, and so are its details.
        live.store_refused(Some(StoreBlock::Locked), "the store's".to_owned());
        assert_eq!(
            live.entry().problem().details.as_deref(),
            Some("the store's")
        );
        assert_eq!(live.entry().problem().admin_consent_address, None);
        live.store_answered();
        live.own.signed_out = None;
        assert_eq!(live.entry().problem(), nothing);
        live.store_refused(None, "none found".to_owned());
        assert_eq!(live.entry().status().reason, Some(StatusReason::Missing));
        assert_eq!(
            live.entry().problem().details.as_deref(),
            Some("none found")
        );
        live.store_answered();
        live.writes_blocked = Some(1);
        assert_eq!(live.entry().status().state, AccountState::KeyringLocked);
        let waiting = live.entry().problem().details.unwrap();
        assert!(
            waiting.starts_with("Asya Drive error: keyring_locked\n"),
            "{waiting}"
        );
    }

    #[test]
    fn a_google_drive_is_taken_once_it_is_known() {
        let mut live = Account::new(google_record(1, None));
        let drives = |live: &Account| live.own.replaced_drives.clone();
        assert_eq!(live.entry().summary().provider, "google");
        // Signed in again while the API is still off: nothing new.
        assert!(!live.set_identity(google_identity(1, None)));
        assert!(live.set_identity(google_identity(1, Some("ROOT1"))));
        assert_eq!(live.own.identity.drive_id(), Some("ROOT1"));
        assert_eq!(drives(&live), Vec::<String>::new());
        assert!(!live.set_identity(google_identity(1, None)));
        assert_eq!(live.own.identity.drive_id(), Some("ROOT1"));
        assert!(live.set_identity(google_identity(1, Some("ROOT2"))));
        assert_eq!(drives(&live), ["ROOT1"]);

        // With a folder another drive is only noted, and one that is not known is none.
        live.record.folder = Some(crate::syncing::record::tests::folder(
            "/home/ada/Google Drive",
        ));
        assert!(!live.set_identity(google_identity(1, None)));
        assert_eq!(live.own.replaced_by, None);
        assert!(!live.set_identity(google_identity(1, Some("ROOT3"))));
        assert!(live.own.replaced_by.is_some());
        assert_eq!(live.own.identity.drive_id(), Some("ROOT2"));
    }

    /// The gate every request for a check goes through.
    #[test]
    fn a_check_is_due_once_per_gap_and_never_before_microsofts_time() {
        let gap = Duration::from_secs(30);
        let long_ago = Instant::now();
        let just_now = long_ago + Duration::from_secs(2);
        let now = long_ago + Duration::from_secs(31);
        let mut live = Account::new(record(1));
        assert!(live.may_check(now, gap));
        live.last_check = Some(long_ago);
        live.last_wake = Some(long_ago);
        assert!(live.may_check(now, gap));
        live.last_check = Some(just_now);
        assert!(!live.may_check(now, gap));
        live.last_check = Some(long_ago);
        live.last_wake = Some(just_now);
        assert!(!live.may_check(now, gap));
        live.last_wake = Some(long_ago);
        live.retry_at = Some(now + Duration::from_secs(1));
        assert!(!live.may_check(now, gap));
        live.retry_at = Some(now);
        assert!(live.may_check(now, gap));
        live.checking = true;
        assert!(!live.may_check(now, gap));
    }

    /// The other clients are forgotten only when no prompt can bring their sign-ins back.
    #[test]
    fn a_settled_client_leaves_the_others_known_while_a_prompt_is_open() {
        let mut account = Account::new(record(1)).own;
        account.client_id = client(1);
        account.other_client_ids = vec![client(3), client(2)];
        account.prompts = vec![left(7, 2)];
        assert!(account.settle_client(client(2)));
        assert_eq!(account.client_id, client(2));
        assert_eq!(account.other_client_ids, [client(1), client(3)]);
        assert!(!account.settle_client(client(2)));
        assert_eq!(account.other_client_ids, [client(1), client(3)]);

        account.prompts.clear();
        assert!(account.settle_client(client(3)));
        assert_eq!(account.client_id, client(3));
        assert_eq!(account.other_client_ids, [] as [ClientId; 0]);
    }
}
