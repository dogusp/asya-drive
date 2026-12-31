//! The server side of the daemon's interface: the object the daemon serves, what it asks of the
//! daemon's core ([`Backend`]), the signals it sends ([`Event`], [`emit`]) and how it claims its
//! name on the bus.

use std::{
    collections::HashSet,
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

use zbus::{
    Connection, interface,
    message::Header,
    names::{BusName, OwnedUniqueName},
    object_server::SignalEmitter,
};

use crate::{
    Admitted, CallerPolicy, OBJECT_PATH, OwnedFile,
    error::DaemonError,
    files,
    sys::{caller::refusal_text, serve::is_there},
    types::{
        ACTIVATION_TOKEN_MAX, AccountDetails, AccountProblem, AccountStatus, AccountStorage,
        AccountSummary, ActivityPage, AddLibraryAnswer, AddressAnswer, AddressLeadsTo, AdoptResult,
        AlwaysKeptPage, Appearance, CONFLICTS_MAX, ChangeFilesAnswer, ChangeOutcome, ChangeStep,
        ClientCheck, ClientDraft, ConflictAnswer, ConflictPage, DOCUMENTS_MAX, DiagnosticsPreview,
        DriveAdoption, EXCLUDED_MAX, FOLDER_PATH_MAX, FilesAnswer, FilesHere, FilesMode,
        FilesNotOpened, FolderCheck, FolderRefusal, FolderTreeStatus, FolderTreeSummary,
        FoundFolder, FreedUp, GooglePage, ISSUE_ID_MAX, ITEM_NAME_MAX, InstallKind, IssueGroup,
        IssuePage, IssueSection, KeptVersion, LibraryDetails, LibraryShortcuts, LibrarySummary,
        LinkAnswer, NewVersion, PAGE_MAX, PASTED_ADDRESS_MAX, PATH_BYTES_MAX, PATH_LEVELS_MAX,
        PROVIDER_ONEDRIVE, PROVIDER_ONEDRIVE_NAME, Page, PastedAddress, PathsAre, PendingSelection,
        Permission, RemoteFolderPage, RemoteOtherPage, Removal, RenameResult, RequestedPage,
        SafetyStop, SecretStoreState, Selection, SelectionAnswer, SelectionPreview, Settings,
        SetupAnswer, ShowResult, SignInStep, SignOutData, SignOutStep, SiteLibraryPage, SitePage,
        SitesAccessAnswer, StartAtLogin, StartFolder, StepData, StopAnswer, StopChoice,
        StopFilePage, StopSort, SyncIssues, SyncProgress, SyncRootStatus, TellBy, UNDO_HOLD_LIMIT,
        UnusableItemPage, WhenStoreUnreachable, check_paths, is_id, is_item_id, is_relative_path,
    },
};

/// A boxed future the [`Backend`] returns, so the trait can be used as `dyn Backend`.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// The files and folders a call is about. Their shape was checked with [`check_paths`]; whether they are in a sync
/// folder, and what they are, is for the core to find out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedFiles {
    /// The account; `None`: that of each path, which is then [`PathsAre::Local`].
    pub account: Option<String>,
    /// What the paths are.
    pub are: PathsAre,
    /// The paths. None only for [`Backend::free_up_space`], with an account.
    pub paths: Vec<Vec<u8>>,
}

/// What the interface asks of the daemon's core. The interface checks the caller (see
/// [`CallerPolicy`]) and the shape of every argument before it calls one of these: account and
/// operation ids have the shape of [`is_id`], choices are parsed, texts are bounded. The core
/// checks the rest (whether an id exists and belongs to the caller).
///
/// `caller` is the unique bus name of the connection that made the call: the core binds the
/// sign-ins and sign-outs it starts, and the view it reports, to it, and forgets them when that
/// connection leaves the bus.
pub trait Backend: Send + Sync + 'static {
    /// The accounts in the order they were added; `Failed` when the core could not start (an
    /// empty list would say "no accounts").
    fn list_accounts(&self) -> BoxFuture<'_, Result<Vec<AccountSummary>, DaemonError>>;
    /// The connection `caller` left the bus: its sign-ins stop and its view is forgotten. The
    /// daemon calls it for every connection that leaves; the interface also calls it when the
    /// caller of a call that started something for it is gone by the time the call returns.
    fn caller_left(&self, caller: &OwnedUniqueName);
    /// One account's status.
    fn account_status(&self, account: String) -> BoxFuture<'_, Result<AccountStatus, DaemonError>>;
    /// One account's storage.
    fn account_storage(
        &self,
        account: String,
    ) -> BoxFuture<'_, Result<AccountStorage, DaemonError>>;
    /// One account's details.
    fn account_details(
        &self,
        account: String,
    ) -> BoxFuture<'_, Result<AccountDetails, DaemonError>>;
    /// What stands behind an account's error state.
    fn account_problem(
        &self,
        account: String,
    ) -> BoxFuture<'_, Result<AccountProblem, DaemonError>>;
    /// Checks the sign-in and the storage of an account now (ignored while a check runs and
    /// within 30 seconds of the last one).
    fn check_now(&self, account: String) -> BoxFuture<'_, Result<(), DaemonError>>;
    /// What the password store can do now.
    fn check_secret_store(&self) -> BoxFuture<'_, SecretStoreState>;
    /// Asks the password store to unlock (or create) its default keyring, without waiting for
    /// the user's answer.
    fn unlock_keyring(&self) -> BoxFuture<'_, ()>;
    /// Starts adding an account; returns the sign-in's id. `client_id` is `None` for the
    /// built-in one.
    fn begin_sign_in(
        &self,
        caller: OwnedUniqueName,
        provider: String,
        client_id: Option<String>,
    ) -> BoxFuture<'_, Result<String, DaemonError>>;
    /// Starts adding an account with a device code: the caller shows an address and a code, and the user
    /// signs in on another device. Returns the sign-in's id. `client_id` is `None` for the built-in one.
    ///
    /// Such codes are what phishing abuses, so nothing but the command line starts this, and only when
    /// its user asks for it (ARCHITECTURE §5).
    fn begin_device_sign_in(
        &self,
        caller: OwnedUniqueName,
        provider: String,
        client_id: Option<String>,
    ) -> BoxFuture<'_, Result<String, DaemonError>> {
        let _ = (caller, provider, client_id);
        no_device_codes()
    }
    /// Starts signing an account in again with a device code; returns the sign-in's id. `client_id` is
    /// `None` for the one the account has; another one is kept only when the sign-in succeeds as the same
    /// account.
    fn reauthenticate_with_device_code(
        &self,
        caller: OwnedUniqueName,
        account: String,
        client_id: Option<String>,
    ) -> BoxFuture<'_, Result<String, DaemonError>> {
        let _ = (caller, account, client_id);
        no_device_codes()
    }
    /// Stops a sign-in the caller started.
    fn cancel_sign_in(
        &self,
        caller: OwnedUniqueName,
        id: String,
    ) -> BoxFuture<'_, Result<(), DaemonError>>;
    /// The address of a sign-in the caller started, for **Copy sign-in address**.
    fn sign_in_address(
        &self,
        caller: OwnedUniqueName,
        id: String,
    ) -> BoxFuture<'_, Result<String, DaemonError>>;
    /// Goes on with a sign-in the caller started from the address its browser ended at, on another
    /// device.
    fn submit_sign_in_address(
        &self,
        caller: OwnedUniqueName,
        id: String,
        address: String,
    ) -> BoxFuture<'_, Result<PastedAddress, DaemonError>> {
        let _ = (caller, id, address);
        no_google()
    }
    /// Starts signing an account in again; returns the sign-in's id.
    fn reauthenticate_account(
        &self,
        caller: OwnedUniqueName,
        account: String,
    ) -> BoxFuture<'_, Result<String, DaemonError>>;
    /// Starts signing an account in again with another client id (`None`: the built-in one);
    /// returns the sign-in's id. The id is replaced only when it succeeds as the same account.
    fn set_client_id(
        &self,
        caller: OwnedUniqueName,
        account: String,
        client_id: Option<String>,
    ) -> BoxFuture<'_, Result<String, DaemonError>>;
    /// Renames an account; `name` was checked with [`crate::types::check_name`] already.
    fn rename_account(
        &self,
        account: String,
        name: String,
    ) -> BoxFuture<'_, Result<RenameResult, DaemonError>>;
    /// Starts signing an account out; returns the sign-out's id.
    fn sign_out(
        &self,
        caller: OwnedUniqueName,
        account: String,
        when_store_unreachable: WhenStoreUnreachable,
    ) -> BoxFuture<'_, Result<String, DaemonError>>;
    /// Stops a sign-out the caller started, if its sign-in is not deleted yet.
    fn cancel_sign_out(
        &self,
        caller: OwnedUniqueName,
        id: String,
    ) -> BoxFuture<'_, Result<(), DaemonError>>;
    /// What the caller's window shows.
    fn report_view(
        &self,
        caller: OwnedUniqueName,
        account: Option<String>,
        page: Page,
        focused: bool,
    ) -> BoxFuture<'_, Result<(), DaemonError>>;

    /// The providers accounts can be added for, `(id, name)`, in the order to offer them. It does not
    /// change while the backend runs.
    fn providers(&self) -> Vec<(String, String)> {
        vec![(
            PROVIDER_ONEDRIVE.to_owned(),
            PROVIDER_ONEDRIVE_NAME.to_owned(),
        )]
    }

    // The user's own clients at Google (DESIGN §18.11), with defaults as below. A draft is bound to its
    // `caller`, and forgotten with it.

    /// Reads the client file behind `file` and keeps what it says as a draft.
    fn read_client_file(
        &self,
        caller: OwnedUniqueName,
        file: OwnedFile,
    ) -> BoxFuture<'_, Result<ClientDraft, DaemonError>> {
        let _ = (caller, file);
        no_google()
    }
    /// Checks a client as it was typed, its secret read from `secret` to the end, and keeps it as a
    /// draft when both are right.
    fn check_client(
        &self,
        caller: OwnedUniqueName,
        client_id: String,
        secret: OwnedFile,
    ) -> BoxFuture<'_, Result<ClientCheck, DaemonError>> {
        let _ = (caller, client_id, secret);
        no_google()
    }
    /// Keeps the client `account` signs in with as a draft.
    fn use_client_of(
        &self,
        caller: OwnedUniqueName,
        account: String,
    ) -> BoxFuture<'_, Result<ClientDraft, DaemonError>> {
        let _ = (caller, account);
        no_google()
    }
    /// Forgets a draft of the caller's; one that is gone already is no error.
    fn drop_client(
        &self,
        caller: OwnedUniqueName,
        draft: String,
    ) -> BoxFuture<'_, Result<(), DaemonError>> {
        let _ = (caller, draft);
        no_google()
    }
    /// Starts adding an account with a client of the user's own; returns the sign-in's id.
    fn begin_sign_in_with_client(
        &self,
        caller: OwnedUniqueName,
        provider: String,
        draft: String,
    ) -> BoxFuture<'_, Result<String, DaemonError>> {
        let _ = (caller, provider, draft);
        no_google()
    }
    /// Gives an account the client of a draft: another secret of the client it has is tried and then
    /// saved, another client needs a sign-in. Returns the sign-in's id. What the account has stays
    /// until the new one works.
    fn set_client(
        &self,
        caller: OwnedUniqueName,
        account: String,
        draft: String,
    ) -> BoxFuture<'_, Result<String, DaemonError>> {
        let _ = (caller, account, draft);
        no_google()
    }
    /// The address of a page of Google's, for the project of the account or the draft where the page
    /// takes one.
    fn google_page(
        &self,
        caller: OwnedUniqueName,
        account: Option<String>,
        draft: Option<String>,
        page: GooglePage,
    ) -> BoxFuture<'_, Result<String, DaemonError>> {
        let _ = (caller, account, draft, page);
        no_google()
    }

    // The folder tree. These answer "failed" unless a backend has a tree, so that a stand-in
    // for tests of something else need not; the daemon's core implements all of them, and its
    // tests call each.

    /// How far the account's folder tree can be trusted.
    fn folder_tree_status(
        &self,
        account: String,
    ) -> BoxFuture<'_, Result<FolderTreeStatus, DaemonError>> {
        let _ = account;
        no_tree()
    }
    /// The tree's size and what of it is kept.
    fn folder_tree_summary(
        &self,
        account: String,
    ) -> BoxFuture<'_, Result<FolderTreeSummary, DaemonError>> {
        let _ = account;
        no_tree()
    }
    /// A folder (`None`: the top level) and at most `limit` of its subfolders (1 to
    /// [`PAGE_MAX`]) after the one with this name and id (`None`: from the first).
    fn list_remote_folders(
        &self,
        account: String,
        folder: Option<String>,
        after: Option<(String, String)>,
        limit: u32,
    ) -> BoxFuture<'_, Result<RemoteFolderPage, DaemonError>> {
        let _ = (account, folder, after, limit);
        no_tree()
    }
    /// The folder at `path`, as a person types it.
    fn find_remote_folder(
        &self,
        account: String,
        path: Vec<String>,
    ) -> BoxFuture<'_, Result<FoundFolder, DaemonError>> {
        let _ = (account, path);
        no_tree()
    }
    /// At most `limit` of the items without a place in the tree, after the one with this id.
    fn list_unusable_items(
        &self,
        account: String,
        after: Option<String>,
        limit: u32,
    ) -> BoxFuture<'_, Result<UnusableItemPage, DaemonError>> {
        let _ = (account, after, limit);
        no_tree()
    }
    /// The excluded folders.
    fn selection(&self, account: String) -> BoxFuture<'_, Result<Selection, DaemonError>> {
        let _ = account;
        no_tree()
    }
    /// Replaces the list of excluded folders; at most [`EXCLUDED_MAX`].
    fn set_selection(
        &self,
        account: String,
        excluded: Vec<String>,
    ) -> BoxFuture<'_, Result<(), DaemonError>> {
        let _ = (account, excluded);
        no_tree()
    }
    /// At most `limit` of the items of a folder (`None`: the top level) that cannot be chosen or cannot
    /// come down as they are, after the one with this name and id.
    fn list_remote_others(
        &self,
        account: String,
        folder: Option<String>,
        after: Option<(String, String)>,
        limit: u32,
    ) -> BoxFuture<'_, Result<RemoteOtherPage, DaemonError>> {
        let _ = (account, folder, after, limit);
        no_tree()
    }
    /// What it would do to leave out `excluded`, but nothing at or below the folders `include`. `check`
    /// is the token of the folder the caller had checked for an account without one.
    fn preview_selection(
        &self,
        caller: OwnedUniqueName,
        account: String,
        excluded: Vec<String>,
        include: Vec<String>,
        check: Option<String>,
    ) -> BoxFuture<'_, Result<SelectionPreview, DaemonError>> {
        let _ = (caller, account, excluded, include, check);
        no_tree()
    }
    /// Leaves out `excluded`, but nothing at or below the folders `include`, once `grace` seconds are
    /// over (0: at once; at most [`UNDO_HOLD_LIMIT`]). What waits belongs to `caller`, and is dropped
    /// with it.
    fn apply_selection(
        &self,
        caller: OwnedUniqueName,
        account: String,
        excluded: Vec<String>,
        include: Vec<String>,
        grace: u32,
    ) -> BoxFuture<'_, Result<SelectionAnswer, DaemonError>> {
        let _ = (caller, account, excluded, include, grace);
        no_tree()
    }
    /// The choice of `caller` for the account that still waits.
    fn pending_selection(
        &self,
        caller: OwnedUniqueName,
        account: String,
    ) -> BoxFuture<'_, Result<PendingSelection, DaemonError>> {
        let _ = (caller, account);
        no_tree()
    }
    /// What `caller` says of the change `id` it made, which still waits. A
    /// [`Commit`](ChangeStep::Commit) answers once the change is made.
    fn pending_change(
        &self,
        caller: OwnedUniqueName,
        id: String,
        step: ChangeStep,
    ) -> BoxFuture<'_, Result<(), DaemonError>> {
        let _ = (caller, id, step);
        Box::pin(std::future::ready(Err(no_change())))
    }
    /// The user has seen the tree's notice.
    fn dismiss_tree_notice(&self, account: String) -> BoxFuture<'_, Result<(), DaemonError>> {
        let _ = account;
        no_tree()
    }

    // Syncing, with defaults for the same reason. A token a check gives is bound to its `caller`,
    // and forgotten with it.

    /// The path proposed for the account's sync folder (DESIGN §7.4).
    fn proposed_sync_root(&self, account: String) -> BoxFuture<'_, Result<String, DaemonError>> {
        let _ = account;
        no_syncing()
    }
    /// Whether the folder at `path` (a full path, or `~/…`) can be the account's sync folder (DESIGN
    /// §7.4). Changes nothing.
    fn check_sync_root(
        &self,
        caller: OwnedUniqueName,
        account: String,
        path: String,
    ) -> BoxFuture<'_, Result<FolderCheck, DaemonError>> {
        let _ = (caller, account, path);
        no_syncing()
    }
    /// Makes the folder a check gave `check_token` for the account's sync folder and starts syncing
    /// (DESIGN §7.8).
    fn finish_setup(
        &self,
        caller: OwnedUniqueName,
        account: String,
        check_token: String,
        excluded: Vec<String>,
    ) -> BoxFuture<'_, Result<SetupAnswer, DaemonError>> {
        let _ = (caller, account, check_token, excluded);
        no_syncing()
    }
    /// Whether the folder at `path` is the account's sync folder, moved: then syncing goes on with it;
    /// or can be used in its place (DESIGN §5.4).
    fn locate_sync_root(
        &self,
        caller: OwnedUniqueName,
        account: String,
        path: String,
    ) -> BoxFuture<'_, Result<FolderCheck, DaemonError>> {
        let _ = (caller, account, path);
        no_syncing()
    }
    /// Syncs with the folder a check gave `check_token` for in place of the account's own, as a merge:
    /// nothing is deleted (DESIGN §5.4).
    fn use_sync_root(
        &self,
        caller: OwnedUniqueName,
        account: String,
        check_token: String,
    ) -> BoxFuture<'_, Result<SetupAnswer, DaemonError>> {
        let _ = (caller, account, check_token);
        no_syncing()
    }
    /// Downloads everything again into the account's folder, which is gone or was emptied (DESIGN
    /// §5.4).
    fn download_again(&self, account: String) -> BoxFuture<'_, Result<SetupAnswer, DaemonError>> {
        let _ = account;
        no_syncing()
    }
    /// Goes on with the account's folder, which lost only Asya Drive's marker (DESIGN §5.6). `files` is how
    /// many files the user was told it holds ([`crate::types::FolderCheck::files`]): with another number nothing
    /// is done, as the missing ones would count as deleted by the user. The number is no proof that they are the
    /// same files. `more` says that the user knows that there are more than were counted, and agreed to go on
    /// with those too ([`crate::types::FolderCheck::more`]); without it nothing is done in such a folder.
    fn continue_with_folder(
        &self,
        account: String,
        files: u64,
        more: bool,
    ) -> BoxFuture<'_, Result<SetupAnswer, DaemonError>> {
        let _ = (account, files, more);
        no_syncing()
    }
    /// What syncing with the drive that replaced the account's means (DESIGN §5.4).
    fn prepare_adopt_drive(
        &self,
        caller: OwnedUniqueName,
        account: String,
    ) -> BoxFuture<'_, Result<DriveAdoption, DaemonError>> {
        let _ = (caller, account);
        no_syncing()
    }
    /// Syncs the account's folder with the drive `drive_token` names, as a merge (DESIGN §5.4).
    fn adopt_replaced_drive(
        &self,
        caller: OwnedUniqueName,
        account: String,
        drive_token: String,
    ) -> BoxFuture<'_, Result<AdoptResult, DaemonError>> {
        let _ = (caller, account, drive_token);
        no_syncing()
    }
    /// Syncs the folder `check_token` was given for with the drive that replaced the account's, as a
    /// merge (DESIGN §5.4).
    fn adopt_drive_in_folder(
        &self,
        caller: OwnedUniqueName,
        account: String,
        check_token: String,
    ) -> BoxFuture<'_, Result<SetupAnswer, DaemonError>> {
        let _ = (caller, account, check_token);
        no_syncing()
    }
    /// The user agreed that what they change in the account's folder reaches the drive, which only
    /// downloaded so far. Both sides are merged first, with nothing deleted.
    fn sync_both_ways(&self, account: String) -> BoxFuture<'_, Result<(), DaemonError>> {
        let _ = account;
        no_syncing()
    }
    /// The disk and the trash of the account's folder (DESIGN §5.3).
    fn sync_root_status(
        &self,
        account: String,
    ) -> BoxFuture<'_, Result<SyncRootStatus, DaemonError>> {
        let _ = account;
        no_syncing()
    }
    /// What syncs right now (DESIGN §5.7).
    fn sync_progress(&self, account: String) -> BoxFuture<'_, Result<SyncProgress, DaemonError>> {
        let _ = account;
        no_syncing()
    }
    /// At most `limit` of the things done, the newest first, before the entry `before` (0: from the
    /// newest) (DESIGN §5.4).
    fn activity(
        &self,
        account: String,
        before: Option<u64>,
        limit: u32,
    ) -> BoxFuture<'_, Result<ActivityPage, DaemonError>> {
        let _ = (account, before, limit);
        no_syncing()
    }
    /// What does not sync, counted by group (DESIGN §10.5), and whether that is known.
    fn sync_issues(&self, account: String) -> BoxFuture<'_, Result<SyncIssues, DaemonError>> {
        let _ = account;
        no_syncing()
    }
    /// At most `limit` files of a group in a section, after the one named (empty: from the first)
    /// (DESIGN §10.5).
    fn sync_issue_items(
        &self,
        account: String,
        group: IssueGroup,
        section: IssueSection,
        after_id: Option<String>,
        limit: u32,
    ) -> BoxFuture<'_, Result<IssuePage, DaemonError>> {
        let _ = (account, group, section, after_id, limit);
        no_syncing()
    }
    /// Tries a group's files again in the next sync, never sooner than Microsoft allows (DESIGN
    /// §10.5); [`DaemonError::NotSyncing`] while nothing syncs the account.
    fn retry_sync_issues(
        &self,
        account: String,
        group: IssueGroup,
    ) -> BoxFuture<'_, Result<(), DaemonError>> {
        let _ = (account, group);
        no_syncing()
    }
    /// The user has seen the news of a group (DESIGN §10.5).
    fn dismiss_sync_issues(
        &self,
        account: String,
        group: IssueGroup,
    ) -> BoxFuture<'_, Result<(), DaemonError>> {
        let _ = (account, group);
        no_syncing()
    }
    /// The user has read what is said of the files that were changed as they went to the trash, up to
    /// those since `until` (DESIGN §10.6).
    fn dismiss_trash_notices(
        &self,
        account: String,
        until: i64,
    ) -> BoxFuture<'_, Result<(), DaemonError>> {
        let _ = (account, until);
        no_syncing()
    }
    /// The same for `group`, one that is a notice ([`IssueGroup::is_notice`]) (DESIGN §18.8).
    fn dismiss_notices(
        &self,
        account: String,
        group: IssueGroup,
        until: i64,
    ) -> BoxFuture<'_, Result<(), DaemonError>> {
        let _ = (account, group, until);
        no_syncing()
    }
    /// At most `limit` files that changed in two places and are not marked as reviewed, the newest first,
    /// before the one named (DESIGN §10.5).
    fn conflicts(
        &self,
        account: String,
        before: Option<u64>,
        limit: u32,
    ) -> BoxFuture<'_, Result<ConflictPage, DaemonError>> {
        let _ = (account, before, limit);
        no_syncing()
    }
    /// Keeps only `keep` of a conflict that was shown as `generation`, once `grace` seconds are over, as
    /// [`apply_selection`](Self::apply_selection) (DESIGN §10.2).
    fn keep_conflict_version(
        &self,
        caller: OwnedUniqueName,
        account: String,
        conflict: u64,
        generation: String,
        keep: KeptVersion,
        grace: u32,
    ) -> BoxFuture<'_, Result<ConflictAnswer, DaemonError>> {
        let _ = (caller, account, conflict, generation, keep, grace);
        no_syncing()
    }
    /// Keeps both versions of a conflict, in the same way (DESIGN §10.2).
    fn review_conflict(
        &self,
        caller: OwnedUniqueName,
        account: String,
        conflict: u64,
        grace: u32,
    ) -> BoxFuture<'_, Result<ConflictAnswer, DaemonError>> {
        let _ = (caller, account, conflict, grace);
        no_syncing()
    }
    /// The same for all of `conflicts` (DESIGN §10.2). One that is gone is passed over.
    fn review_conflicts(
        &self,
        caller: OwnedUniqueName,
        account: String,
        conflicts: Vec<u64>,
        grace: u32,
    ) -> BoxFuture<'_, Result<ConflictAnswer, DaemonError>> {
        let _ = (caller, account, conflicts, grace);
        no_syncing()
    }
    /// The user's answer for the documents `items`, whose links they deleted here; for how many of them
    /// it is taken (DESIGN §18.8); [`DaemonError::NotSyncing`] when nobody could take it.
    fn answer_deleted_links(
        &self,
        account: String,
        items: Vec<String>,
        answer: LinkAnswer,
    ) -> BoxFuture<'_, Result<u32, DaemonError>> {
        let _ = (account, items, answer);
        no_syncing()
    }
    /// Takes the documents `items` out of the drive's trash; for how many of them that is tried (DESIGN
    /// §18.8); [`DaemonError::NotSyncing`] when nobody could, [`DaemonError::OnlyDownloads`] for an account that
    /// changes nothing on its drive.
    fn restore_documents(
        &self,
        account: String,
        items: Vec<String>,
    ) -> BoxFuture<'_, Result<u32, DaemonError>> {
        let _ = (account, items);
        no_syncing()
    }
    /// The address where `item`, one of the files that do not sync, is seen in a browser; `None`: the
    /// drive's trash (DESIGN §18.8).
    fn web_page(
        &self,
        account: String,
        item: Option<String>,
    ) -> BoxFuture<'_, Result<String, DaemonError>> {
        let _ = (account, item);
        no_syncing()
    }
    /// What waits for the user's decision, in the order to look at it, and what is answered until
    /// that is carried out ([`SafetyStop::answered`]); empty when there is nothing (DESIGN §6).
    fn safety_stops(&self, account: String) -> BoxFuture<'_, Result<Vec<SafetyStop>, DaemonError>> {
        let _ = account;
        no_syncing()
    }
    /// At most `limit` files of a safety stop after the first `offset`, sorted by `name`, `folder` or
    /// `size` (DESIGN §6).
    fn safety_stop_files(
        &self,
        account: String,
        stop: String,
        offset: u32,
        limit: u32,
        sort: StopSort,
    ) -> BoxFuture<'_, Result<StopFilePage, DaemonError>> {
        let _ = (account, stop, offset, limit, sort);
        no_syncing()
    }
    /// Answers a safety stop, for exactly its files (DESIGN §6).
    fn resolve_safety_stop(
        &self,
        account: String,
        stop: String,
        choice: StopChoice,
    ) -> BoxFuture<'_, Result<StopAnswer, DaemonError>> {
        let _ = (account, stop, choice);
        no_syncing()
    }
    /// Stops syncing until `Resume`, over restarts too (DESIGN §5.4).
    fn pause(&self, account: String) -> BoxFuture<'_, Result<(), DaemonError>> {
        let _ = account;
        no_syncing()
    }
    /// Goes on syncing (DESIGN §5.4).
    fn resume(&self, account: String) -> BoxFuture<'_, Result<(), DaemonError>> {
        let _ = account;
        no_syncing()
    }
    /// Opens the account's folder in the file manager (DESIGN §5.8); `activation_token` may be empty.
    fn open_sync_root(
        &self,
        account: String,
        activation_token: Option<String>,
    ) -> BoxFuture<'_, Result<ShowResult, DaemonError>> {
        let _ = (account, activation_token);
        no_syncing()
    }
    /// Shows something in the account's folder, by its path in it, in the file manager; it is never
    /// opened (DESIGN §5.8).
    fn show_in_folder(
        &self,
        account: String,
        path: String,
        activation_token: Option<String>,
    ) -> BoxFuture<'_, Result<ShowResult, DaemonError>> {
        let _ = (account, path, activation_token);
        no_syncing()
    }
    /// Lets the account's large files go on the metered network there is now, until all are done or the
    /// network is not known to be metered any more.
    fn sync_anyway(&self, account: String) -> BoxFuture<'_, Result<(), DaemonError>> {
        let _ = account;
        no_syncing()
    }

    // The daemon's life on the desktop. A backend without settings answers as its defaults do.

    /// The settings.
    fn settings(&self) -> BoxFuture<'_, Result<Settings, DaemonError>> {
        no_settings()
    }
    /// Turns starting at login on or off, and gives what is known of it a moment later.
    fn set_start_at_login(&self, on: bool) -> BoxFuture<'_, Result<StartAtLogin, DaemonError>> {
        let _ = on;
        no_settings()
    }
    /// Shows the tray icon, or takes it away.
    fn set_show_tray(&self, shown: bool) -> BoxFuture<'_, Result<(), DaemonError>> {
        let _ = shown;
        no_settings()
    }
    /// Keeps whether the window is light or dark.
    fn set_appearance(&self, appearance: Appearance) -> BoxFuture<'_, Result<(), DaemonError>> {
        let _ = appearance;
        no_settings()
    }
    /// Whether large files wait on a metered network.
    fn set_pause_on_metered(&self, on: bool) -> BoxFuture<'_, Result<(), DaemonError>> {
        let _ = on;
        no_settings()
    }
    /// The page that was asked for, once.
    fn take_requested_page(&self) -> BoxFuture<'_, Result<RequestedPage, DaemonError>> {
        no_settings()
    }
    /// Prepares a report for "Save diagnostics", with the names of files, folders and accounts if
    /// `include_names`; it is kept for `caller` until it leaves the bus.
    fn prepare_diagnostics(
        &self,
        caller: OwnedUniqueName,
        include_names: bool,
    ) -> BoxFuture<'_, Result<DiagnosticsPreview, DaemonError>> {
        let _ = (caller, include_names);
        no_settings()
    }
    /// Writes the archive of a report `caller` prepared into `file`.
    fn save_diagnostics(
        &self,
        caller: OwnedUniqueName,
        id: String,
        file: OwnedFile,
    ) -> BoxFuture<'_, Result<(), DaemonError>> {
        let _ = (caller, id, file);
        no_settings()
    }
    /// Stops the daemon, once this was answered.
    fn quit(&self) -> BoxFuture<'_, Result<(), DaemonError>> {
        no_settings()
    }

    /// Which folders become ordinary ones before the programs are removed. Nothing changes.
    fn before_removal(&self) -> BoxFuture<'_, Result<Removal, DaemonError>> {
        no_files_on_demand()
    }
    /// Makes them ordinary ones and stops the daemon, unless more than `told` files are online only.
    fn make_ready_for_removal(&self, told: u64) -> BoxFuture<'_, Result<Removal, DaemonError>> {
        let _ = told;
        no_files_on_demand()
    }

    // A new version (DESIGN §21).

    /// The package the daemon came in; it never changes while the daemon runs.
    fn install_kind(&self) -> InstallKind {
        InstallKind::Source
    }
    /// The day the daemon's version was released, in seconds since 1970; `None` for one that was not.
    fn released_at(&self) -> Option<i64> {
        None
    }
    /// Asks GitHub whether there is a newer version: the only thing that ever does. A call that comes while
    /// it is being asked waits for the same answer.
    fn check_new_version(&self) -> BoxFuture<'_, Result<NewVersion, DaemonError>> {
        Box::pin(std::future::ready(Err(DaemonError::Failed(
            "this daemon asks for no new version".to_owned(),
        ))))
    }
    /// Ends that at once, for everybody who waits; without one it does nothing.
    fn cancel_new_version(&self) {}

    // Files on demand (DESIGN §20.9), with defaults for a backend that has none.

    /// As [`finish_setup`](Self::finish_setup), and says how the files are to be kept. Without a token the system
    /// chooses the folder (macOS), which only [`FilesMode::WhenOpened`] allows.
    fn finish_setup_as(
        &self,
        caller: OwnedUniqueName,
        account: String,
        check_token: Option<String>,
        excluded: Vec<String>,
        files: FilesMode,
    ) -> BoxFuture<'_, Result<SetupAnswer, DaemonError>> {
        let _ = (caller, account, check_token, excluded, files);
        no_files_on_demand()
    }
    /// How the account's files are kept, and what of them is here.
    fn files_here(&self, account: String) -> BoxFuture<'_, Result<FilesHere, DaemonError>> {
        let _ = account;
        no_files_on_demand()
    }
    /// Changes how they are kept; with `free_up` what is safely on the drive leaves this computer afterwards.
    /// [`FilesMode::WhenOpened`] while it changes to [`FilesMode::Everything`] stops that.
    fn change_files(
        &self,
        account: String,
        files: FilesMode,
        free_up: bool,
    ) -> BoxFuture<'_, Result<ChangeFilesAnswer, DaemonError>> {
        let _ = (account, files, free_up);
        no_files_on_demand()
    }
    /// Where the account's files can go when everything is to be kept, where the system chose their folder (macOS): in a
    /// new folder in `folder`, or without one in the place that is proposed. Changes nothing.
    fn place_for_files(
        &self,
        account: String,
        folder: Option<String>,
    ) -> BoxFuture<'_, Result<FolderCheck, DaemonError>> {
        let _ = (account, folder);
        no_files_on_demand()
    }
    /// As [`change_files`](Self::change_files) with [`FilesMode::Everything`], and says where the files go: a path
    /// [`place_for_files`](Self::place_for_files) gave.
    fn keep_everything_in(
        &self,
        account: String,
        path: String,
    ) -> BoxFuture<'_, Result<ChangeFilesAnswer, DaemonError>> {
        let _ = (account, path);
        no_files_on_demand()
    }
    /// At most `limit` of what is always kept, after the one with this path (`None`: from the first).
    fn list_always_kept(
        &self,
        account: String,
        after: Option<String>,
        limit: u32,
    ) -> BoxFuture<'_, Result<AlwaysKeptPage, DaemonError>> {
        let _ = (account, after, limit);
        no_files_on_demand()
    }
    /// Always keeps `files`, at once, or no longer, once `grace` seconds are over.
    ///
    /// With [`TellBy::Notification`] it answers [`Taken`](crate::types::FilesResult::Taken) as soon as it can, does
    /// not depend on `caller` any more, and tells what could not be done in a notification; so for the two below.
    fn set_always_kept(
        &self,
        caller: OwnedUniqueName,
        files: NamedFiles,
        kept: bool,
        grace: u32,
        tell: TellBy,
    ) -> BoxFuture<'_, Result<FilesAnswer, DaemonError>> {
        let _ = (caller, files, kept, grace, tell);
        no_files_on_demand()
    }
    /// Frees the space of `files`, or with no path of everything that isn't always kept, once `grace` seconds are
    /// over. What waits belongs to `caller`, and is dropped with it; what has begun goes on.
    /// A [`Commit`](ChangeStep::Commit) of it answers once it has begun, and [`freed_up`](Self::freed_up) says how
    /// it ends.
    fn free_up_space(
        &self,
        caller: OwnedUniqueName,
        files: NamedFiles,
        grace: u32,
        tell: TellBy,
    ) -> BoxFuture<'_, Result<FilesAnswer, DaemonError>> {
        let _ = (caller, files, grace, tell);
        no_files_on_demand()
    }
    /// Downloads what of `files` is online only, once.
    fn download_now(
        &self,
        caller: OwnedUniqueName,
        files: NamedFiles,
        tell: TellBy,
    ) -> BoxFuture<'_, Result<FilesAnswer, DaemonError>> {
        let _ = (caller, files, tell);
        no_files_on_demand()
    }
    /// How the freeing `change` of `caller` ended, or how far it is.
    fn freed_up(
        &self,
        caller: OwnedUniqueName,
        account: String,
        change: String,
    ) -> BoxFuture<'_, Result<FreedUp, DaemonError>> {
        let _ = (caller, account, change);
        no_files_on_demand()
    }
    /// Stops a download that runs because its file was opened; one that has ended is no error.
    fn stop_fetch(&self, account: String, fetch: u64) -> BoxFuture<'_, Result<(), DaemonError>> {
        let _ = (account, fetch);
        no_files_on_demand()
    }
    /// The files that could not be opened.
    fn files_not_opened(
        &self,
        account: String,
    ) -> BoxFuture<'_, Result<FilesNotOpened, DaemonError>> {
        let _ = account;
        no_files_on_demand()
    }
    /// The user has read of them.
    fn dismiss_files_not_opened(&self, account: String) -> BoxFuture<'_, Result<(), DaemonError>> {
        let _ = account;
        no_files_on_demand()
    }

    // SharePoint libraries. Whatever takes an account's id takes a library's too, but for the calls about the
    // sign-in, the storage and the name, which refuse it.

    /// The libraries in the order they were added.
    fn list_libraries(&self) -> BoxFuture<'_, Result<Vec<LibrarySummary>, DaemonError>> {
        no_libraries()
    }
    /// What only a library has.
    fn library_details(
        &self,
        library: String,
    ) -> BoxFuture<'_, Result<LibraryDetails, DaemonError>> {
        let _ = library;
        no_libraries()
    }
    /// Whether the account may look for sites; with `again` Microsoft is asked also when it refused a moment ago.
    fn sites_access(
        &self,
        account: String,
        again: bool,
    ) -> BoxFuture<'_, Result<SitesAccessAnswer, DaemonError>> {
        let _ = (account, again);
        no_libraries()
    }
    /// Starts signing the account in once more, for one permission more; the sign-in's id.
    fn begin_permission(
        &self,
        caller: OwnedUniqueName,
        account: String,
        permission: Permission,
    ) -> BoxFuture<'_, Result<String, DaemonError>> {
        let _ = (caller, account, permission);
        no_libraries()
    }
    /// The sites that match `words`; without any those the user follows. `next` goes on with a list of `caller`'s.
    /// A new question of a caller ends its one before.
    fn find_sites(
        &self,
        caller: OwnedUniqueName,
        account: String,
        words: String,
        next: Option<String>,
    ) -> BoxFuture<'_, Result<SitePage, DaemonError>> {
        let _ = (caller, account, words, next);
        no_libraries()
    }
    /// The libraries of a site.
    fn site_libraries(
        &self,
        caller: OwnedUniqueName,
        account: String,
        site: String,
        next: Option<String>,
    ) -> BoxFuture<'_, Result<SiteLibraryPage, DaemonError>> {
        let _ = (caller, account, site, next);
        no_libraries()
    }
    /// Where a pasted address leads. It is not to be logged.
    fn look_at_address(
        &self,
        caller: OwnedUniqueName,
        account: String,
        address: String,
    ) -> BoxFuture<'_, Result<AddressAnswer, DaemonError>> {
        let _ = (caller, account, address);
        no_libraries()
    }
    /// The shortcuts of the account's own drive that lead into a library.
    fn library_shortcuts(
        &self,
        caller: OwnedUniqueName,
        account: String,
    ) -> BoxFuture<'_, Result<LibraryShortcuts, DaemonError>> {
        let _ = (caller, account);
        no_libraries()
    }
    /// Adds the library with this drive below the account; `starts_with` alone starts checked in its setup.
    fn add_library(
        &self,
        caller: OwnedUniqueName,
        account: String,
        drive: String,
        starts_with: Option<StartFolder>,
    ) -> BoxFuture<'_, Result<AddLibraryAnswer, DaemonError>> {
        let _ = (caller, account, drive, starts_with);
        no_libraries()
    }
    /// Ends syncing a library. Every file stays but those that are online only, and nothing changes on the site.
    fn stop_library(&self, library: String) -> BoxFuture<'_, Result<(), DaemonError>> {
        let _ = library;
        no_libraries()
    }
    /// The same for a library whose setup is not finished; one that is set up by now stays. Whether it ended.
    fn cancel_library(&self, library: String) -> BoxFuture<'_, Result<bool, DaemonError>> {
        let _ = library;
        no_libraries()
    }
    /// Counts a library that took no changes as one that does, until an upload says otherwise.
    fn try_writing_again(&self, library: String) -> BoxFuture<'_, Result<(), DaemonError>> {
        let _ = library;
        no_libraries()
    }
    /// The user has read that a library takes no changes.
    fn dismiss_read_only(&self, library: String) -> BoxFuture<'_, Result<(), DaemonError>> {
        let _ = library;
        no_libraries()
    }
}

/// The answer of a backend without libraries.
fn no_libraries<'a, T: Send + 'a>() -> BoxFuture<'a, Result<T, DaemonError>> {
    Box::pin(std::future::ready(Err(DaemonError::NotSupported(
        "this daemon has no SharePoint libraries".to_owned(),
    ))))
}

/// The answer of a backend without files on demand.
fn no_files_on_demand<'a, T: Send + 'a>() -> BoxFuture<'a, Result<T, DaemonError>> {
    Box::pin(std::future::ready(Err(DaemonError::NotSupported(
        "this daemon has no files on demand".to_owned(),
    ))))
}

/// The answer of a backend that keeps no settings.
fn no_settings<'a, T: Send + 'a>() -> BoxFuture<'a, Result<T, DaemonError>> {
    Box::pin(std::future::ready(Err(DaemonError::Failed(
        "this daemon keeps no settings".to_owned(),
    ))))
}

/// The answer of a backend that syncs nothing.
fn no_syncing<'a, T: Send + 'a>() -> BoxFuture<'a, Result<T, DaemonError>> {
    Box::pin(std::future::ready(Err(DaemonError::Failed(
        "this daemon syncs nothing".to_owned(),
    ))))
}

/// The answer of a backend that knows no Google accounts.
fn no_google<'a, T: Send + 'a>() -> BoxFuture<'a, Result<T, DaemonError>> {
    Box::pin(std::future::ready(Err(DaemonError::Failed(
        "this daemon has no Google accounts".to_owned(),
    ))))
}

/// The answer of a backend that signs in through a browser only.
fn no_device_codes<'a, T: Send + 'a>() -> BoxFuture<'a, Result<T, DaemonError>> {
    Box::pin(std::future::ready(Err(DaemonError::Failed(
        "this daemon has no sign-in with a device code".to_owned(),
    ))))
}

/// The answer of a backend without a folder tree.
fn no_tree<'a, T: Send + 'a>() -> BoxFuture<'a, Result<T, DaemonError>> {
    Box::pin(std::future::ready(Err(DaemonError::Failed(
        "this daemon keeps no folder tree".to_owned(),
    ))))
}

/// The constants the object serves as properties.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct About {
    /// The daemon's version, as in its `Cargo.toml`.
    pub version: String,
    /// The redirect address registered for the client id (`http://localhost`), for the client
    /// id dialogs (DESIGN §9.4).
    pub redirect_uri: String,
}

/// The longest client id of Microsoft's accepted, in bytes; a GUID is 36.
const CLIENT_ID_MAX: usize = 64;
/// The longest text taken as a Google client's ID, in bytes. Google's have about 72; a longer one, as
/// when something else was pasted, is said to be malformed by whoever checks it.
const GOOGLE_CLIENT_ID_MAX: usize = 4096;
/// The longest account name accepted before it is checked, in bytes: 64 characters of 4 bytes,
/// with room for the spaces trimming removes.
const NAME_BYTES_MAX: usize = 1024;
/// The longest provider id accepted, in bytes.
const PROVIDER_MAX: usize = 64;

/// The longest text that names the versions of a conflict, in bytes.
const GENERATION_MAX: usize = 128;

/// The object the daemon serves at [`OBJECT_PATH`], implementing [`crate::INTERFACE`].
///
/// It decides nothing itself: it checks who calls ([`CallerPolicy`]) and the shape of every
/// argument, then asks the [`Backend`]. Its members are listed in the crate's documentation.
///
/// Every error a member of the interface returns is named under [`crate::ERROR_PREFIX`], never
/// `org.freedesktop.DBus.Error.*`, which clients read as the bus's answers (the crate's "Error
/// names"). The tests below call the interface every way it can fail and check that.
#[derive(Clone)]
pub struct DaemonInterface {
    about: About,
    backend: Arc<dyn Backend>,
    policy: CallerPolicy,
    refusals: Arc<Mutex<Refusals>>,
}

/// How many refused callers are remembered; past it the set starts again, and the next refusal
/// of each may be logged at info once more. Unique names are never reused on a bus.
const REFUSED_REMEMBERED: usize = 4096;

/// How many refusals are logged at info in one [`REFUSALS_WINDOW`], whoever they are of.
const REFUSALS_AT_INFO: u32 = 10;

/// The time [`REFUSALS_AT_INFO`] counts in.
const REFUSALS_WINDOW: Duration = Duration::from_secs(10 * 60);

/// Which refused calls are logged at info: the first of each caller, and of all callers
/// together a few per ten minutes. A program that keeps calling, on one connection or on a new
/// one each time, cannot fill the journal.
#[derive(Debug, Default)]
struct Refusals {
    /// The callers refused so far.
    callers: HashSet<OwnedUniqueName>,
    /// When the current window began.
    since: Option<Instant>,
    /// Refusals logged at info in it.
    logged: u32,
}

/// How a refusal is logged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LogAs {
    /// At info.
    Info,
    /// At info, the last one of this window.
    LastInfo,
    /// At debug.
    Debug,
}

impl Refusals {
    /// How the refusal of `caller` at `now` is logged.
    fn log_as(&mut self, caller: &OwnedUniqueName, now: Instant) -> LogAs {
        if self.callers.len() >= REFUSED_REMEMBERED {
            self.callers.clear();
        }
        if !self.callers.insert(caller.clone()) {
            return LogAs::Debug;
        }
        if self
            .since
            .is_none_or(|since| now.saturating_duration_since(since) >= REFUSALS_WINDOW)
        {
            self.since = Some(now);
            self.logged = 0;
        }
        if self.logged >= REFUSALS_AT_INFO {
            return LogAs::Debug;
        }
        self.logged += 1;
        if self.logged == REFUSALS_AT_INFO {
            LogAs::LastInfo
        } else {
            LogAs::Info
        }
    }
}

impl DaemonInterface {
    /// Who may call it.
    pub(crate) fn policy(&self) -> &CallerPolicy {
        &self.policy
    }
}

#[cfg(not(target_os = "linux"))]
impl DaemonInterface {
    /// The same object for the one caller of a connection of its own.
    pub(crate) fn for_caller(&self, policy: CallerPolicy) -> Self {
        Self {
            about: self.about.clone(),
            backend: Arc::clone(&self.backend),
            policy,
            refusals: Arc::clone(&self.refusals),
        }
    }

    /// Tells the core that `caller` is gone.
    pub(crate) fn caller_left(&self, caller: &OwnedUniqueName) {
        self.backend.caller_left(caller);
    }
}

impl std::fmt::Debug for DaemonInterface {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DaemonInterface")
            .field("about", &self.about)
            .field("policy", &self.policy)
            .finish_non_exhaustive()
    }
}

impl DaemonInterface {
    /// Creates the object: `about` for its constant properties, `backend` for everything else,
    /// `policy` to decide who may call.
    #[must_use]
    pub fn new(about: About, backend: Arc<dyn Backend>, policy: CallerPolicy) -> Self {
        Self {
            about,
            backend,
            policy,
            refusals: Arc::default(),
        }
    }

    /// Logs the refusal of `caller`'s call of `member`, `reason` in a fixed sentence.
    fn log_refusal(
        &self,
        caller: &OwnedUniqueName,
        member: Option<&str>,
        reason: &(dyn std::fmt::Display + Sync),
    ) {
        let log_as = self
            .refusals
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .log_as(caller, Instant::now());
        match log_as {
            LogAs::Info | LogAs::LastInfo => tracing::info!(
                caller = %caller,
                member,
                %reason,
                "refused a call; later refusals of this caller are logged at debug"
            ),
            LogAs::Debug => {
                tracing::debug!(caller = %caller, member, %reason, "refused a call");
            }
        }
        if log_as == LogAs::LastInfo {
            tracing::info!(
                "many callers were refused; for the next minutes refusals are logged at debug only"
            );
        }
    }

    /// Checks the caller of the call `header` belongs to; `own` for the calls only our own
    /// window and CLI may make.
    async fn admit(
        &self,
        connection: &Connection,
        header: &Header<'_>,
        own: bool,
    ) -> Result<OwnedUniqueName, DaemonError> {
        let Some(caller) = self.policy.caller(header) else {
            return Err(DaemonError::NotAllowed(
                "nobody vouches for who makes this call".to_owned(),
            ));
        };
        let member = header.member().map(ToString::to_string);
        match self.policy.check(connection, &caller).await {
            Ok(Admitted::Own) => Ok(caller),
            Ok(Admitted::Other) if !own => Ok(caller),
            Ok(Admitted::Other) => {
                self.log_refusal(
                    &caller,
                    member.as_deref(),
                    &"only Asya Drive's own window and CLI may make this call",
                );
                Err(DaemonError::NotAllowed(
                    "Asya Drive's background service accepts this only from the Asya Drive window \
                     and asya-drive-cli installed on this system"
                        .to_owned(),
                ))
            }
            Err(refusal) => {
                self.log_refusal(&caller, member.as_deref(), &refusal);
                Err(DaemonError::NotAllowed(refusal_text(&refusal)))
            }
        }
    }

    /// After a call that started something bound to `caller` (a sign-in, a view): when the
    /// caller left while the call ran, the departure may have come before the thing existed and
    /// been missed, so it is told again now. A caller still there is told later by the departure
    /// itself.
    async fn forget_if_gone(&self, connection: &Connection, caller: &OwnedUniqueName) {
        if !is_there(connection, caller).await {
            tracing::debug!(caller = %caller, "the caller left while its call ran");
            self.backend.caller_left(caller);
        }
    }
}

/// Checks an account id's shape.
fn account_id(account: &str) -> Result<String, DaemonError> {
    if is_id(account) {
        Ok(account.to_owned())
    } else {
        Err(DaemonError::UnknownAccount(
            "no account has this id".to_owned(),
        ))
    }
}

/// Checks the shape of a client draft's id.
fn draft_id(draft: &str) -> Result<String, DaemonError> {
    if is_id(draft) {
        Ok(draft.to_owned())
    } else {
        Err(DaemonError::UnknownClient(
            "no client is kept under this id".to_owned(),
        ))
    }
}

/// Checks a folder id's shape; empty is `None`.
fn item_id(id: &str) -> Result<Option<String>, DaemonError> {
    if id.is_empty() {
        Ok(None)
    } else if is_item_id(id) {
        Ok(Some(id.to_owned()))
    } else {
        Err(DaemonError::UnknownFolder(
            "no folder has this id".to_owned(),
        ))
    }
}

/// Checks the shape of an id Microsoft gave for a site or a drive.
fn sharepoint_id(id: &str, what: &str) -> Result<String, DaemonError> {
    if is_item_id(id) {
        Ok(id.to_owned())
    } else {
        Err(DaemonError::InvalidArgument(format!(
            "that isn't the id of a {what}"
        )))
    }
}

/// Checks what a list goes on with; empty is `None`, the start.
fn list_goes_on(next: &str) -> Result<Option<String>, DaemonError> {
    if next.is_empty() {
        Ok(None)
    } else if is_id(next) {
        Ok(Some(next.to_owned()))
    } else {
        Err(DaemonError::InvalidArgument(
            "this list does not go on; ask for it anew".to_owned(),
        ))
    }
}

/// Checks the folder a new library starts with; without an id there is none, and then no name either.
fn start_folder(id: &str, name: &str) -> Result<Option<StartFolder>, DaemonError> {
    if name.len() > ITEM_NAME_MAX || (id.is_empty() && !name.is_empty()) {
        return Err(DaemonError::InvalidArgument(
            "a folder needs its id and a name of its length".to_owned(),
        ));
    }
    Ok(item_id(id)?.map(|id| StartFolder {
        id,
        name: (!name.is_empty()).then(|| name.to_owned()),
    }))
}

/// Checks how many entries a list call asks for.
fn page_limit(limit: u32) -> Result<u32, DaemonError> {
    if (1..=PAGE_MAX).contains(&limit) {
        Ok(limit)
    } else {
        Err(DaemonError::InvalidArgument(format!(
            "a list gives 1 to {PAGE_MAX} entries at a time"
        )))
    }
}

/// Checks a path's bounds; what it names is the core's to find out.
fn folder_path(path: Vec<String>) -> Result<Vec<String>, DaemonError> {
    let bytes = path
        .iter()
        .fold(0_usize, |sum, name| sum.saturating_add(name.len()));
    if path.len() > PATH_LEVELS_MAX || bytes > PATH_BYTES_MAX {
        return Err(DaemonError::InvalidArgument(
            "that path is too long".to_owned(),
        ));
    }
    Ok(path)
}

/// Checks the shape of a token a check gave.
fn given_token(token: &str) -> Result<String, DaemonError> {
    if is_id(token) {
        Ok(token.to_owned())
    } else {
        Err(DaemonError::UnknownCheck(
            "no check gave this token".to_owned(),
        ))
    }
}

/// Checks a list of folders to exclude: its length and the shape of each id.
fn excluded_folders(excluded: Vec<String>) -> Result<Vec<String>, DaemonError> {
    if excluded.len() > EXCLUDED_MAX {
        return Err(DaemonError::InvalidArgument(format!(
            "at most {EXCLUDED_MAX} folders can be excluded"
        )));
    }
    if !excluded.iter().all(|id| is_item_id(id)) {
        return Err(DaemonError::UnknownFolder(
            "no folder has this id".to_owned(),
        ));
    }
    Ok(excluded)
}

/// Checks a list of folders to include: as [`excluded_folders`].
fn included_folders(include: Vec<String>) -> Result<Vec<String>, DaemonError> {
    if include.len() > EXCLUDED_MAX {
        return Err(DaemonError::InvalidArgument(format!(
            "at most {EXCLUDED_MAX} folders can be included at a time"
        )));
    }
    excluded_folders(include)
}

/// Checks the files a call names. Only with `may_be_all` no path means everything, and then the account has to be
/// said.
fn named_files(
    account: &str,
    are: &str,
    paths: Vec<Vec<u8>>,
    may_be_all: bool,
) -> Result<NamedFiles, DaemonError> {
    let are = known(
        choice(are, "kind of path")?,
        &PathsAre::Unknown,
        "kind of path",
    )?;
    let account = match (account, are) {
        ("", PathsAre::Local) => None,
        (account, _) => Some(account_id(account)?),
    };
    check_paths(are, &paths).map_err(|error| DaemonError::InvalidArgument(error.to_string()))?;
    if paths.is_empty() && !(may_be_all && account.is_some()) {
        return Err(DaemonError::InvalidArgument(
            "name at least one file or folder".to_owned(),
        ));
    }
    Ok(NamedFiles {
        account,
        are,
        paths,
    })
}

/// Parses how files are to be kept.
fn files_mode(files: &str) -> Result<FilesMode, DaemonError> {
    known(
        choice(files, "way to keep files")?,
        &FilesMode::Unknown,
        "way to keep files",
    )
}

/// Checks where a result is to be told. Nobody is left to take a change back that a file manager asked for.
fn told_by(tell: &str, grace: u32) -> Result<TellBy, DaemonError> {
    let tell = known(
        choice(tell, "way to tell")?,
        &TellBy::Unknown,
        "way to tell",
    )?;
    if tell == TellBy::Notification && grace != 0 {
        return Err(DaemonError::InvalidArgument(
            "what is told in a notification does not wait".to_owned(),
        ));
    }
    Ok(tell)
}

/// Checks the shape of a change's id.
fn change_id(id: &str) -> Result<String, DaemonError> {
    if is_id(id) {
        Ok(id.to_owned())
    } else {
        Err(no_change())
    }
}

/// Checks how long a change is to wait.
fn grace_period(grace: u32) -> Result<u32, DaemonError> {
    if grace > UNDO_HOLD_LIMIT {
        return Err(DaemonError::InvalidArgument(format!(
            "a change waits {UNDO_HOLD_LIMIT} seconds at the most"
        )));
    }
    Ok(grace)
}

/// Checks the id of a conflict; whether there is one is the core's to find out.
fn conflict_id(id: u64) -> Result<u64, DaemonError> {
    if id == 0 || i64::try_from(id).is_err() {
        return Err(DaemonError::InvalidArgument(
            "no conflict has this id".to_owned(),
        ));
    }
    Ok(id)
}

/// Checks the conflicts a call names: how many, and each id.
fn conflict_ids(ids: Vec<u64>) -> Result<Vec<u64>, DaemonError> {
    if !(1..=CONFLICTS_MAX).contains(&ids.len()) {
        return Err(DaemonError::InvalidArgument(format!(
            "name 1 to {CONFLICTS_MAX} conflicts at a time"
        )));
    }
    ids.into_iter().map(conflict_id).collect()
}

/// Checks the shape of what names both versions of a conflict.
fn generation(text: &str) -> Result<String, DaemonError> {
    let is_one = !text.is_empty()
        && text.len() <= GENERATION_MAX
        && text.bytes().all(|byte| byte.is_ascii_alphanumeric());
    if is_one {
        Ok(text.to_owned())
    } else {
        Err(DaemonError::InvalidArgument(
            "that names no version of a conflict".to_owned(),
        ))
    }
}

fn no_change() -> DaemonError {
    DaemonError::UnknownChange("no change waits under this id".to_owned())
}

/// The entry a page goes on after, from its name and its id; both empty: from the first.
fn entry_after(name: &str, id: &str) -> Result<Option<(String, String)>, DaemonError> {
    match (name, item_id(id)?) {
        ("", None) => Ok(None),
        (name, Some(id)) if !name.is_empty() && name.len() <= ITEM_NAME_MAX => {
            Ok(Some((name.to_owned(), id)))
        }
        _ => Err(DaemonError::InvalidArgument(
            "the entry to go on after needs its name and its id".to_owned(),
        )),
    }
}

/// Checks a path inside a sync folder.
fn relative_path(path: &str) -> Result<String, DaemonError> {
    if is_relative_path(path) {
        Ok(path.to_owned())
    } else {
        Err(DaemonError::InvalidArgument(
            "that isn't a path inside the sync folder".to_owned(),
        ))
    }
}

/// Checks the id a page of files goes on after; empty is `None`. It is compared, never looked up.
fn issue_id(id: &str) -> Result<Option<String>, DaemonError> {
    if id.len() > ISSUE_ID_MAX {
        return Err(DaemonError::InvalidArgument(
            "no file has this id".to_owned(),
        ));
    }
    Ok((!id.is_empty()).then(|| id.to_owned()))
}

/// Checks the documents a call names: how many, and the shape of each id.
fn documents(items: Vec<String>) -> Result<Vec<String>, DaemonError> {
    if !(1..=DOCUMENTS_MAX).contains(&items.len()) {
        return Err(DaemonError::InvalidArgument(format!(
            "name 1 to {DOCUMENTS_MAX} documents at a time"
        )));
    }
    if !items.iter().all(|id| is_item_id(id)) {
        return Err(no_document());
    }
    Ok(items)
}

fn no_document() -> DaemonError {
    DaemonError::InvalidArgument("no item has this id".to_owned())
}

/// Checks up to when the user has read something.
fn read_until(until: i64) -> Result<i64, DaemonError> {
    if until < 0 {
        return Err(DaemonError::InvalidArgument(
            "the time is before 1970".to_owned(),
        ));
    }
    Ok(until)
}

/// The activation token, when it is one: showing a folder does not depend on it.
fn usable_token(token: &str) -> Option<String> {
    let usable = !token.is_empty()
        && token.len() <= ACTIVATION_TOKEN_MAX
        && token.bytes().all(|byte| (b' '..=b'~').contains(&byte));
    usable.then(|| token.to_owned())
}

/// Refuses the value a choice this version does not know reads as.
fn known<T: PartialEq>(value: T, unknown: &T, what: &str) -> Result<T, DaemonError> {
    if value == *unknown {
        Err(DaemonError::InvalidArgument(format!("unknown {what}")))
    } else {
        Ok(value)
    }
}

/// Checks a client id's length; its form is checked by the core. Empty means the built-in one.
fn client_id(text: &str) -> Result<Option<String>, DaemonError> {
    if text.len() > CLIENT_ID_MAX {
        return Err(DaemonError::InvalidArgument(
            "that isn't a client id".to_owned(),
        ));
    }
    Ok((!text.is_empty()).then(|| text.to_owned()))
}

/// Parses a choice sent as a string.
fn choice<T: serde::de::DeserializeOwned>(text: &str, what: &str) -> Result<T, DaemonError> {
    if text.len() > 64 {
        return Err(DaemonError::InvalidArgument(format!("unknown {what}")));
    }
    let deserializer: serde::de::value::StrDeserializer<'_, serde::de::value::Error> =
        serde::de::IntoDeserializer::into_deserializer(text);
    T::deserialize(deserializer)
        .map_err(|_| DaemonError::InvalidArgument(format!("unknown {what}")))
}

#[interface(name = "io.github.dogusp.AsyaDrive.Daemon1")]
impl DaemonInterface {
    /// The daemon's version, as in its `Cargo.toml`. It never changes while a daemon runs.
    #[zbus(property(emits_changed_signal = "const"))]
    fn version(&self) -> String {
        self.about.version.clone()
    }

    /// The providers accounts can be added for, `(id, name)`.
    #[zbus(property(emits_changed_signal = "const"))]
    fn providers(&self) -> Vec<(String, String)> {
        self.backend.providers()
    }

    /// The redirect address of the client id dialogs (DESIGN §9.4).
    #[zbus(property(emits_changed_signal = "const"))]
    fn redirect_uri(&self) -> String {
        self.about.redirect_uri.clone()
    }

    /// The package this Asya Drive came in, set when it was built (DESIGN §21.4).
    #[zbus(property(emits_changed_signal = "const"))]
    fn install_kind(&self) -> String {
        self.backend.install_kind().name().to_owned()
    }

    /// The day this version was released, in seconds since 1970; 0 for one that was not, as a property
    /// cannot be absent (DESIGN §21.4).
    #[zbus(property(emits_changed_signal = "const"))]
    fn released_at(&self) -> i64 {
        self.backend.released_at().unwrap_or(0)
    }

    /// The accounts in the order they were added (DESIGN §7.8). Any admitted caller.
    async fn list_accounts(
        &self,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<Vec<AccountSummary>, DaemonError> {
        self.admit(connection, &header, false).await?;
        self.backend.list_accounts().await
    }

    /// An account's status (DESIGN §5.4). Any admitted caller.
    async fn account_status(
        &self,
        account: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<AccountStatus, DaemonError> {
        self.admit(connection, &header, false).await?;
        self.backend.account_status(account_id(account)?).await
    }

    /// An account's storage (DESIGN §5.5). Any admitted caller.
    async fn account_storage(
        &self,
        account: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<AccountStorage, DaemonError> {
        self.admit(connection, &header, false).await?;
        self.backend.account_storage(account_id(account)?).await
    }

    /// An account's details (DESIGN §9.7). Any admitted caller.
    async fn account_details(
        &self,
        account: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<AccountDetails, DaemonError> {
        self.admit(connection, &header, false).await?;
        self.backend.account_details(account_id(account)?).await
    }

    /// What stands behind an account's error state (DESIGN §5.4). Own: it carries Microsoft's
    /// messages.
    async fn account_problem(
        &self,
        account: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<AccountProblem, DaemonError> {
        self.admit(connection, &header, true).await?;
        self.backend.account_problem(account_id(account)?).await
    }

    /// Checks an account's sign-in and storage now (DESIGN §5.4). Any admitted caller.
    async fn check_now(
        &self,
        account: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), DaemonError> {
        self.admit(connection, &header, false).await?;
        self.backend.check_now(account_id(account)?).await
    }

    /// What the password store can do now (DESIGN §7.8). Any admitted caller.
    async fn check_secret_store(
        &self,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<SecretStoreState, DaemonError> {
        self.admit(connection, &header, false).await?;
        Ok(self.backend.check_secret_store().await)
    }

    /// Asks the password store to unlock its keyring, or to create one; returns at once (DESIGN
    /// §5.4). Any admitted caller.
    async fn unlock_keyring(
        &self,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), DaemonError> {
        self.admit(connection, &header, false).await?;
        self.backend.unlock_keyring().await;
        Ok(())
    }

    /// Starts adding an account (DESIGN §7.8); `client_id` empty for the built-in one. Own.
    async fn begin_sign_in(
        &self,
        provider: &str,
        client_id: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<String, DaemonError> {
        let caller = self.admit(connection, &header, true).await?;
        if provider.len() > PROVIDER_MAX {
            return Err(DaemonError::InvalidArgument("unknown provider".to_owned()));
        }
        let client_id = self::client_id(client_id)?;
        let id = self
            .backend
            .begin_sign_in(caller.clone(), provider.to_owned(), client_id)
            .await?;
        self.forget_if_gone(connection, &caller).await;
        Ok(id)
    }

    /// Starts adding an account with a device code (ARCHITECTURE §5, "Device codes"); `client_id` empty
    /// for the built-in one. Own. Only the caller is told the code.
    async fn begin_device_sign_in(
        &self,
        provider: &str,
        client_id: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<String, DaemonError> {
        let caller = self.admit(connection, &header, true).await?;
        if provider.len() > PROVIDER_MAX {
            return Err(DaemonError::InvalidArgument("unknown provider".to_owned()));
        }
        let client_id = self::client_id(client_id)?;
        let id = self
            .backend
            .begin_device_sign_in(caller.clone(), provider.to_owned(), client_id)
            .await?;
        self.forget_if_gone(connection, &caller).await;
        Ok(id)
    }

    /// Stops a sign-in this connection started (DESIGN §7.8). Own.
    async fn cancel_sign_in(
        &self,
        id: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), DaemonError> {
        let caller = self.admit(connection, &header, true).await?;
        if !is_id(id) {
            return Err(DaemonError::UnknownSignIn(
                "no sign-in has this id".to_owned(),
            ));
        }
        self.backend.cancel_sign_in(caller, id.to_owned()).await
    }

    /// The address of a sign-in this connection started, for **Copy sign-in address** (DESIGN
    /// §7.8). Own.
    async fn sign_in_address(
        &self,
        id: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<String, DaemonError> {
        let caller = self.admit(connection, &header, true).await?;
        if !is_id(id) {
            return Err(DaemonError::UnknownSignIn(
                "no sign-in has this id".to_owned(),
            ));
        }
        self.backend.sign_in_address(caller, id.to_owned()).await
    }

    /// Goes on with a sign-in this connection started from `address`, where the browser of another device
    /// ended (ARCHITECTURE §5, "Machines without a browser"). Own. The address holds a code that is
    /// worth nothing without what the daemon keeps of the attempt; it goes into no log all the same.
    async fn submit_sign_in_address(
        &self,
        id: &str,
        address: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<PastedAddress, DaemonError> {
        let caller = self.admit(connection, &header, true).await?;
        if !is_id(id) {
            return Err(DaemonError::UnknownSignIn(
                "no sign-in has this id".to_owned(),
            ));
        }
        if address.len() > PASTED_ADDRESS_MAX {
            return Ok(PastedAddress::NotTheAddress);
        }
        self.backend
            .submit_sign_in_address(caller, id.to_owned(), address.to_owned())
            .await
    }

    /// Reads the file of a client the user made at Google (DESIGN §18.3). Own.
    async fn read_client_file(
        &self,
        file: files::Sent,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<ClientDraft, DaemonError> {
        let caller = self.admit(connection, &header, true).await?;
        let draft = self
            .backend
            .read_client_file(caller.clone(), self.policy.receive(file)?)
            .await?;
        self.forget_if_gone(connection, &caller).await;
        Ok(draft)
    }

    /// Checks a client of Google's as it was typed; the secret comes through a pipe or a file in memory,
    /// and an empty one checks the ID alone (DESIGN §18.3). Own.
    async fn check_client(
        &self,
        client_id: &str,
        secret: files::Sent,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<ClientCheck, DaemonError> {
        let caller = self.admit(connection, &header, true).await?;
        if client_id.len() > GOOGLE_CLIENT_ID_MAX {
            return Err(DaemonError::InvalidArgument(
                "that isn't a client id".to_owned(),
            ));
        }
        let check = self
            .backend
            .check_client(
                caller.clone(),
                client_id.to_owned(),
                self.policy.receive(secret)?,
            )
            .await?;
        self.forget_if_gone(connection, &caller).await;
        Ok(check)
    }

    /// Keeps the client `account` signs in with for another account (DESIGN §18.3). Own; its secret is
    /// not given out.
    async fn use_client_of(
        &self,
        account: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<ClientDraft, DaemonError> {
        let caller = self.admit(connection, &header, true).await?;
        let draft = self
            .backend
            .use_client_of(caller.clone(), account_id(account)?)
            .await?;
        self.forget_if_gone(connection, &caller).await;
        Ok(draft)
    }

    /// Forgets a client kept for this connection. Own.
    async fn drop_client(
        &self,
        draft: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), DaemonError> {
        let caller = self.admit(connection, &header, true).await?;
        self.backend.drop_client(caller, draft_id(draft)?).await
    }

    /// Starts adding an account with a client of the user's own (DESIGN §18.3). Own.
    async fn begin_sign_in_with_client(
        &self,
        provider: &str,
        draft: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<String, DaemonError> {
        let caller = self.admit(connection, &header, true).await?;
        if provider.len() > PROVIDER_MAX {
            return Err(DaemonError::InvalidArgument("unknown provider".to_owned()));
        }
        let id = self
            .backend
            .begin_sign_in_with_client(caller.clone(), provider.to_owned(), draft_id(draft)?)
            .await?;
        self.forget_if_gone(connection, &caller).await;
        Ok(id)
    }

    /// Gives an account another client of the user's own, or its client another secret (DESIGN §18.7).
    /// Own.
    async fn set_client(
        &self,
        account: &str,
        draft: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<String, DaemonError> {
        let caller = self.admit(connection, &header, true).await?;
        let account = account_id(account)?;
        let id = self
            .backend
            .set_client(caller.clone(), account, draft_id(draft)?)
            .await?;
        self.forget_if_gone(connection, &caller).await;
        Ok(id)
    }

    /// The fixed address of a page of Google's, with the project of `account` or `draft` (either may be
    /// empty) where the page takes it (DESIGN §18.3). Own.
    async fn google_page(
        &self,
        account: &str,
        draft: &str,
        page: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<String, DaemonError> {
        let caller = self.admit(connection, &header, true).await?;
        let account = (!account.is_empty())
            .then(|| account_id(account))
            .transpose()?;
        let draft = (!draft.is_empty()).then(|| draft_id(draft)).transpose()?;
        let page = choice(page, "page of Google's")?;
        self.backend.google_page(caller, account, draft, page).await
    }

    /// Starts signing an account in again (DESIGN §5.4). Own.
    async fn reauthenticate_account(
        &self,
        account: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<String, DaemonError> {
        let caller = self.admit(connection, &header, true).await?;
        let id = self
            .backend
            .reauthenticate_account(caller.clone(), account_id(account)?)
            .await?;
        self.forget_if_gone(connection, &caller).await;
        Ok(id)
    }

    /// Starts signing an account in again with a device code (ARCHITECTURE §5, "Device codes");
    /// `client_id` empty for the one it has. Own. Only the caller is told the code.
    async fn reauthenticate_with_device_code(
        &self,
        account: &str,
        client_id: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<String, DaemonError> {
        let caller = self.admit(connection, &header, true).await?;
        let account = account_id(account)?;
        let client_id = self::client_id(client_id)?;
        let id = self
            .backend
            .reauthenticate_with_device_code(caller.clone(), account, client_id)
            .await?;
        self.forget_if_gone(connection, &caller).await;
        Ok(id)
    }

    /// Starts signing an account in with another client id, empty for the built-in one
    /// (DESIGN §9.7). Own.
    async fn set_client_id(
        &self,
        account: &str,
        client_id: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<String, DaemonError> {
        let caller = self.admit(connection, &header, true).await?;
        let account = account_id(account)?;
        let client_id = self::client_id(client_id)?;
        let id = self
            .backend
            .set_client_id(caller.clone(), account, client_id)
            .await?;
        self.forget_if_gone(connection, &caller).await;
        Ok(id)
    }

    /// Renames an account (DESIGN §9.7). Own.
    async fn rename_account(
        &self,
        account: &str,
        name: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<RenameResult, DaemonError> {
        self.admit(connection, &header, true).await?;
        let account = account_id(account)?;
        if name.len() > NAME_BYTES_MAX {
            return Ok(RenameResult::TooLong);
        }
        match crate::types::check_name(name) {
            Ok(name) => self.backend.rename_account(account, name).await,
            Err(refused) => Ok(refused),
        }
    }

    /// Starts signing an account out, `when_store_unreachable` being `refuse` or `defer`
    /// (DESIGN §9.7). Own.
    async fn sign_out(
        &self,
        account: &str,
        when_store_unreachable: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<String, DaemonError> {
        let caller = self.admit(connection, &header, true).await?;
        let account = account_id(account)?;
        let when = choice(
            when_store_unreachable,
            "choice for an unreachable password store",
        )?;
        self.backend.sign_out(caller, account, when).await
    }

    /// Stops a sign-out this connection started, while its sign-in is not deleted yet. Own.
    async fn cancel_sign_out(
        &self,
        id: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), DaemonError> {
        let caller = self.admit(connection, &header, true).await?;
        if !is_id(id) {
            return Err(DaemonError::UnknownSignOut(
                "no sign-out has this id".to_owned(),
            ));
        }
        self.backend.cancel_sign_out(caller, id.to_owned()).await
    }

    /// Tells the daemon which account (empty for none) and page the window shows and whether it
    /// has focus (DESIGN §4.5). Own.
    async fn report_view(
        &self,
        account: &str,
        page: &str,
        focused: bool,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), DaemonError> {
        let caller = self.admit(connection, &header, true).await?;
        let account = if account.is_empty() {
            None
        } else {
            Some(account_id(account)?)
        };
        let page = choice(page, "page")?;
        self.backend
            .report_view(caller.clone(), account, page, focused)
            .await?;
        self.forget_if_gone(connection, &caller).await;
        Ok(())
    }

    /// How far the account's folder tree can be trusted. Any admitted caller: it names nothing
    /// that is on the drive.
    async fn folder_tree_status(
        &self,
        account: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<FolderTreeStatus, DaemonError> {
        self.admit(connection, &header, false).await?;
        self.backend.folder_tree_status(account_id(account)?).await
    }

    /// The size of the account's folder tree and what of it is kept. Own: it speaks of what is
    /// only on OneDrive.
    async fn folder_tree_summary(
        &self,
        account: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<FolderTreeSummary, DaemonError> {
        self.admit(connection, &header, true).await?;
        self.backend.folder_tree_summary(account_id(account)?).await
    }

    /// A folder (empty: the top level) with at most `limit` of its subfolders, after the one
    /// named (both empty: from the first) (DESIGN §8.8). Own.
    #[expect(
        clippy::too_many_arguments,
        reason = "two of them are zbus's, not the caller's"
    )]
    async fn list_remote_folders(
        &self,
        account: &str,
        folder: &str,
        after_name: &str,
        after_id: &str,
        limit: u32,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<RemoteFolderPage, DaemonError> {
        self.admit(connection, &header, true).await?;
        let account = account_id(account)?;
        let folder = item_id(folder)?;
        let limit = page_limit(limit)?;
        let after = entry_after(after_name, after_id)?;
        self.backend
            .list_remote_folders(account, folder, after, limit)
            .await
    }

    /// The folder at `path`, one name per level: byte for byte, or where nothing has the name,
    /// whatever its case. Own.
    async fn find_remote_folder(
        &self,
        account: &str,
        path: Vec<String>,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<FoundFolder, DaemonError> {
        self.admit(connection, &header, true).await?;
        self.backend
            .find_remote_folder(account_id(account)?, folder_path(path)?)
            .await
    }

    /// At most `limit` of the items OneDrive describes in a way no tree can hold, after the one
    /// named (empty: from the first). Own.
    async fn list_unusable_items(
        &self,
        account: &str,
        after_id: &str,
        limit: u32,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<UnusableItemPage, DaemonError> {
        self.admit(connection, &header, true).await?;
        self.backend
            .list_unusable_items(account_id(account)?, item_id(after_id)?, page_limit(limit)?)
            .await
    }

    /// The folders the user excluded (DESIGN §8.8). Own: they are only on OneDrive.
    async fn selection(
        &self,
        account: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<Selection, DaemonError> {
        self.admit(connection, &header, true).await?;
        self.backend.selection(account_id(account)?).await
    }

    /// Replaces the list of excluded folders (DESIGN §8.8); each must be a folder of the
    /// account's tree, and one that is not refuses the whole list. Own.
    async fn set_selection(
        &self,
        account: &str,
        excluded: Vec<String>,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), DaemonError> {
        self.admit(connection, &header, true).await?;
        let account = account_id(account)?;
        let excluded = excluded_folders(excluded)?;
        self.backend.set_selection(account, excluded).await
    }

    /// What of a folder (empty: the top level) cannot be chosen or cannot come down as it is, at most
    /// `limit` after the one named (DESIGN §19.5). Own.
    #[expect(
        clippy::too_many_arguments,
        reason = "two of them are zbus's, not the caller's"
    )]
    async fn list_remote_others(
        &self,
        account: &str,
        folder: &str,
        after_name: &str,
        after_id: &str,
        limit: u32,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<RemoteOtherPage, DaemonError> {
        self.admit(connection, &header, true).await?;
        let account = account_id(account)?;
        let folder = item_id(folder)?;
        let limit = page_limit(limit)?;
        // Some of them have no name.
        let after = match item_id(after_id)? {
            Some(id) if after_name.is_empty() => Some((String::new(), id)),
            _ => entry_after(after_name, after_id)?,
        };
        self.backend
            .list_remote_others(account, folder, after, limit)
            .await
    }

    /// What a choice of folders would do (DESIGN §8.4). Own.
    async fn preview_selection(
        &self,
        account: &str,
        excluded: Vec<String>,
        include: Vec<String>,
        check_token: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<SelectionPreview, DaemonError> {
        let caller = self.admit(connection, &header, true).await?;
        let account = account_id(account)?;
        let excluded = excluded_folders(excluded)?;
        let include = included_folders(include)?;
        let check = if check_token.is_empty() {
            None
        } else {
            Some(given_token(check_token)?)
        };
        self.backend
            .preview_selection(caller, account, excluded, include, check)
            .await
    }

    /// Replaces the excluded folders of an account after `grace` seconds (DESIGN §19.4). Own.
    async fn apply_selection(
        &self,
        account: &str,
        excluded: Vec<String>,
        include: Vec<String>,
        grace: u32,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<SelectionAnswer, DaemonError> {
        let caller = self.admit(connection, &header, true).await?;
        let account = account_id(account)?;
        let excluded = excluded_folders(excluded)?;
        let include = included_folders(include)?;
        let grace = grace_period(grace)?;
        let answer = self
            .backend
            .apply_selection(caller.clone(), account, excluded, include, grace)
            .await;
        self.forget_if_gone(connection, &caller).await;
        answer
    }

    /// The choice of folders of this connection that still waits. Own.
    async fn pending_selection(
        &self,
        account: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<PendingSelection, DaemonError> {
        let caller = self.admit(connection, &header, true).await?;
        self.backend
            .pending_selection(caller, account_id(account)?)
            .await
    }

    /// Stops the time of a change that waits (DESIGN §4.5). Own, and only its maker's.
    async fn hold_pending_change(
        &self,
        id: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), DaemonError> {
        let caller = self.admit(connection, &header, true).await?;
        self.backend
            .pending_change(caller, change_id(id)?, ChangeStep::Hold)
            .await
    }

    /// Lets the time of a change that waits go on. Own, and only its maker's.
    async fn release_pending_change(
        &self,
        id: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), DaemonError> {
        let caller = self.admit(connection, &header, true).await?;
        self.backend
            .pending_change(caller, change_id(id)?, ChangeStep::Release)
            .await
    }

    /// Makes a change that waits now, and answers once it is made. Own, and only its maker's.
    async fn commit_pending_change(
        &self,
        id: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), DaemonError> {
        let caller = self.admit(connection, &header, true).await?;
        self.backend
            .pending_change(caller, change_id(id)?, ChangeStep::Commit)
            .await
    }

    /// Takes a change that waits back. Own, and only its maker's.
    async fn cancel_pending_change(
        &self,
        id: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), DaemonError> {
        let caller = self.admit(connection, &header, true).await?;
        self.backend
            .pending_change(caller, change_id(id)?, ChangeStep::Cancel)
            .await
    }

    /// The user has seen what `FolderTreeStatus` gives as `notice`. Own.
    async fn dismiss_tree_notice(
        &self,
        account: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), DaemonError> {
        self.admit(connection, &header, true).await?;
        self.backend.dismiss_tree_notice(account_id(account)?).await
    }

    /// The path proposed for the account's sync folder (DESIGN §7.4). Own: it may hold the
    /// organisation's name.
    async fn proposed_sync_root(
        &self,
        account: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<String, DaemonError> {
        self.admit(connection, &header, true).await?;
        self.backend.proposed_sync_root(account_id(account)?).await
    }

    /// Whether the folder at `path` (a full path, or `~/…`) can be the account's sync folder (DESIGN
    /// §7.4). Changes nothing. Own: it looks into the user's folders.
    async fn check_sync_root(
        &self,
        account: &str,
        path: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<FolderCheck, DaemonError> {
        let caller = self.admit(connection, &header, true).await?;
        let account = account_id(account)?;
        if path.len() > FOLDER_PATH_MAX {
            return Ok(FolderCheck::refused(FolderRefusal::UnusablePath));
        }
        let answer = self
            .backend
            .check_sync_root(caller.clone(), account, path.to_owned())
            .await?;
        self.forget_if_gone(connection, &caller).await;
        Ok(answer)
    }

    /// Makes the folder a check gave `check_token` for the account's sync folder and starts syncing
    /// (DESIGN §7.8). Own.
    async fn finish_setup(
        &self,
        account: &str,
        check_token: &str,
        excluded: Vec<String>,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<SetupAnswer, DaemonError> {
        let caller = self.admit(connection, &header, true).await?;
        let answer = self
            .backend
            .finish_setup(
                caller.clone(),
                account_id(account)?,
                given_token(check_token)?,
                excluded_folders(excluded)?,
            )
            .await?;
        self.forget_if_gone(connection, &caller).await;
        Ok(answer)
    }

    /// Whether the folder at `path` is the account's sync folder, moved: then syncing goes on with it;
    /// or can be used in its place (DESIGN §5.4). Own.
    async fn locate_sync_root(
        &self,
        account: &str,
        path: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<FolderCheck, DaemonError> {
        let caller = self.admit(connection, &header, true).await?;
        let account = account_id(account)?;
        if path.len() > FOLDER_PATH_MAX {
            return Ok(FolderCheck::refused(FolderRefusal::UnusablePath));
        }
        let answer = self
            .backend
            .locate_sync_root(caller.clone(), account, path.to_owned())
            .await?;
        self.forget_if_gone(connection, &caller).await;
        Ok(answer)
    }

    /// Syncs with the folder a check gave `check_token` for in place of the account's own, as a merge:
    /// nothing is deleted (DESIGN §5.4). Own.
    async fn use_sync_root(
        &self,
        account: &str,
        check_token: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<SetupAnswer, DaemonError> {
        let caller = self.admit(connection, &header, true).await?;
        let answer = self
            .backend
            .use_sync_root(
                caller.clone(),
                account_id(account)?,
                given_token(check_token)?,
            )
            .await?;
        self.forget_if_gone(connection, &caller).await;
        Ok(answer)
    }

    /// Downloads everything again into the account's folder, which is gone or was emptied (DESIGN
    /// §5.4). Own.
    async fn download_again(
        &self,
        account: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<SetupAnswer, DaemonError> {
        self.admit(connection, &header, true).await?;
        self.backend.download_again(account_id(account)?).await
    }

    /// Goes on with the account's folder, which lost only Asya Drive's marker and holds `files` files, as
    /// the user was told, or `more` than could be counted (DESIGN §5.6). Own.
    async fn continue_with_folder(
        &self,
        account: &str,
        files: u64,
        more: bool,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<SetupAnswer, DaemonError> {
        self.admit(connection, &header, true).await?;
        self.backend
            .continue_with_folder(account_id(account)?, files, more)
            .await
    }

    /// What syncing with the drive that replaced the account's means (DESIGN §5.4). Own.
    async fn prepare_adopt_drive(
        &self,
        account: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<DriveAdoption, DaemonError> {
        let caller = self.admit(connection, &header, true).await?;
        let answer = self
            .backend
            .prepare_adopt_drive(caller.clone(), account_id(account)?)
            .await?;
        self.forget_if_gone(connection, &caller).await;
        Ok(answer)
    }

    /// Syncs the account's folder with the drive `drive_token` names, as a merge (DESIGN §5.4). Own.
    async fn adopt_replaced_drive(
        &self,
        account: &str,
        drive_token: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<AdoptResult, DaemonError> {
        let caller = self.admit(connection, &header, true).await?;
        let answer = self
            .backend
            .adopt_replaced_drive(
                caller.clone(),
                account_id(account)?,
                given_token(drive_token)?,
            )
            .await?;
        self.forget_if_gone(connection, &caller).await;
        Ok(answer)
    }

    /// Syncs the folder a check gave `check_token` for with the drive that replaced the account's, as a
    /// merge (DESIGN §5.4). Own.
    async fn adopt_drive_in_folder(
        &self,
        account: &str,
        check_token: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<SetupAnswer, DaemonError> {
        let caller = self.admit(connection, &header, true).await?;
        let answer = self
            .backend
            .adopt_drive_in_folder(
                caller.clone(),
                account_id(account)?,
                given_token(check_token)?,
            )
            .await?;
        self.forget_if_gone(connection, &caller).await;
        Ok(answer)
    }

    /// The user agreed that what they change in the account's folder reaches the drive, which only
    /// downloaded so far. Both sides are merged first, with nothing deleted. Own.
    async fn sync_both_ways(
        &self,
        account: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), DaemonError> {
        self.admit(connection, &header, true).await?;
        self.backend.sync_both_ways(account_id(account)?).await
    }

    /// The disk and the trash of the account's folder (DESIGN §5.3). Any admitted caller.
    async fn sync_root_status(
        &self,
        account: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<SyncRootStatus, DaemonError> {
        self.admit(connection, &header, false).await?;
        self.backend.sync_root_status(account_id(account)?).await
    }

    /// What syncs right now (DESIGN §5.7). Any admitted caller.
    async fn sync_progress(
        &self,
        account: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<SyncProgress, DaemonError> {
        self.admit(connection, &header, false).await?;
        self.backend.sync_progress(account_id(account)?).await
    }

    /// At most `limit` of the things done, the newest first, before the entry `before` (0: from the
    /// newest) (DESIGN §5.4). Any admitted caller.
    async fn activity(
        &self,
        account: &str,
        before: u64,
        limit: u32,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<ActivityPage, DaemonError> {
        self.admit(connection, &header, false).await?;
        self.backend
            .activity(
                account_id(account)?,
                (before != 0).then_some(before),
                page_limit(limit)?,
            )
            .await
    }

    /// What does not sync, counted by group (DESIGN §10.5). Any admitted caller: it has no names.
    async fn sync_issues(
        &self,
        account: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<SyncIssues, DaemonError> {
        self.admit(connection, &header, false).await?;
        self.backend.sync_issues(account_id(account)?).await
    }

    /// At most `limit` files of a group in a section, after the one named (empty: from the first)
    /// (DESIGN §10.5). Own: some are only on OneDrive.
    #[expect(
        clippy::too_many_arguments,
        reason = "two of them are zbus's, not the caller's"
    )]
    async fn sync_issue_items(
        &self,
        account: &str,
        group: &str,
        section: &str,
        after_id: &str,
        limit: u32,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<IssuePage, DaemonError> {
        self.admit(connection, &header, true).await?;
        self.backend
            .sync_issue_items(
                account_id(account)?,
                known(choice(group, "group")?, &IssueGroup::Unknown, "group")?,
                known(
                    choice(section, "section")?,
                    &IssueSection::Unknown,
                    "section",
                )?,
                issue_id(after_id)?,
                page_limit(limit)?,
            )
            .await
    }

    /// At most `limit` files that changed in two places and are not marked as reviewed, the newest first,
    /// before the one named (0: from the newest) (DESIGN §10.5). Own: it has their names.
    async fn conflicts(
        &self,
        account: &str,
        before: u64,
        limit: u32,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<ConflictPage, DaemonError> {
        self.admit(connection, &header, true).await?;
        let before = match before {
            0 => None,
            before => Some(conflict_id(before)?),
        };
        self.backend
            .conflicts(account_id(account)?, before, page_limit(limit)?)
            .await
    }

    /// Keeps one version of a conflict alone, after `grace` seconds (DESIGN §10.2). Own.
    #[expect(
        clippy::too_many_arguments,
        reason = "two of them are zbus's, not the caller's"
    )]
    async fn keep_conflict_version(
        &self,
        account: &str,
        conflict: u64,
        generation: &str,
        keep: &str,
        grace: u32,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<ConflictAnswer, DaemonError> {
        let caller = self.admit(connection, &header, true).await?;
        let (account, conflict) = (account_id(account)?, conflict_id(conflict)?);
        let generation = self::generation(generation)?;
        let keep = known(choice(keep, "version")?, &KeptVersion::Unknown, "version")?;
        let grace = grace_period(grace)?;
        let answer = self
            .backend
            .keep_conflict_version(caller.clone(), account, conflict, generation, keep, grace)
            .await;
        self.forget_if_gone(connection, &caller).await;
        answer
    }

    /// Keeps both versions of a conflict, after `grace` seconds (DESIGN §10.2). Own.
    async fn review_conflict(
        &self,
        account: &str,
        conflict: u64,
        grace: u32,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<ConflictAnswer, DaemonError> {
        let caller = self.admit(connection, &header, true).await?;
        let (account, conflict) = (account_id(account)?, conflict_id(conflict)?);
        let grace = grace_period(grace)?;
        let answer = self
            .backend
            .review_conflict(caller.clone(), account, conflict, grace)
            .await;
        self.forget_if_gone(connection, &caller).await;
        answer
    }

    /// Keeps both versions of all of `conflicts`, after `grace` seconds (DESIGN §10.2). Own.
    async fn review_conflicts(
        &self,
        account: &str,
        conflicts: Vec<u64>,
        grace: u32,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<ConflictAnswer, DaemonError> {
        let caller = self.admit(connection, &header, true).await?;
        let (account, conflicts) = (account_id(account)?, conflict_ids(conflicts)?);
        let grace = grace_period(grace)?;
        let answer = self
            .backend
            .review_conflicts(caller.clone(), account, conflicts, grace)
            .await;
        self.forget_if_gone(connection, &caller).await;
        answer
    }

    /// Tries a group's files again in the next sync, never sooner than Microsoft allows (DESIGN
    /// §10.5). Any admitted caller.
    async fn retry_sync_issues(
        &self,
        account: &str,
        group: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), DaemonError> {
        self.admit(connection, &header, false).await?;
        self.backend
            .retry_sync_issues(
                account_id(account)?,
                known(choice(group, "group")?, &IssueGroup::Unknown, "group")?,
            )
            .await
    }

    /// The user has seen the news of a group (DESIGN §10.5). Own.
    async fn dismiss_sync_issues(
        &self,
        account: &str,
        group: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), DaemonError> {
        self.admit(connection, &header, true).await?;
        self.backend
            .dismiss_sync_issues(
                account_id(account)?,
                known(choice(group, "group")?, &IssueGroup::Unknown, "group")?,
            )
            .await
    }

    /// The user has read what is said of the files that were changed as they went to the trash: those
    /// since `until` or before are told no more, one that came later still is (DESIGN §10.6). `until` is
    /// the newest time that was shown; a later one counts as the newest there is. Own.
    async fn dismiss_trash_notices(
        &self,
        account: &str,
        until: i64,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), DaemonError> {
        self.admit(connection, &header, true).await?;
        self.backend
            .dismiss_trash_notices(account_id(account)?, read_until(until)?)
            .await
    }

    /// The same for any group that is a notice (DESIGN §18.8). Own.
    async fn dismiss_notices(
        &self,
        account: &str,
        group: &str,
        until: i64,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), DaemonError> {
        self.admit(connection, &header, true).await?;
        let account = account_id(account)?;
        let group: IssueGroup = choice(group, "group")?;
        if !group.is_notice() {
            return Err(DaemonError::InvalidArgument(
                "this group stays until its cause is gone".to_owned(),
            ));
        }
        self.backend
            .dismiss_notices(account, group, read_until(until)?)
            .await
    }

    /// The user's answer for the documents `items`, whose links they deleted here (DESIGN §18.8). It holds
    /// for those the files that do not sync have under `link_deleted` at this moment, and no others: how
    /// many these are. `NotSyncing` when nobody could take it. Own: it can move documents to the drive's trash.
    async fn answer_deleted_links(
        &self,
        account: &str,
        items: Vec<String>,
        answer: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<u32, DaemonError> {
        self.admit(connection, &header, true).await?;
        self.backend
            .answer_deleted_links(
                account_id(account)?,
                documents(items)?,
                known(choice(answer, "answer")?, &LinkAnswer::Unknown, "answer")?,
            )
            .await
    }

    /// Takes the documents `items` out of the drive's trash, with the folders above them that are in it
    /// (DESIGN §18.8). It holds for those under `link_in_trash` at this moment, and no others: how many
    /// these are. One that the drive does not give back goes on being told. Own.
    async fn restore_documents(
        &self,
        account: &str,
        items: Vec<String>,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<u32, DaemonError> {
        self.admit(connection, &header, true).await?;
        self.backend
            .restore_documents(account_id(account)?, documents(items)?)
            .await
    }

    /// The address where `item`, one of the files that do not sync, is seen in a browser, or its folder
    /// where its name is the matter; the drive's trash when it is empty (DESIGN §18.8). It is built from
    /// the checked id, and the caller opens it. Own.
    async fn web_page(
        &self,
        account: &str,
        item: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<String, DaemonError> {
        self.admit(connection, &header, true).await?;
        let account = account_id(account)?;
        if !(item.is_empty() || is_item_id(item)) {
            return Err(no_document());
        }
        let item = (!item.is_empty()).then(|| item.to_owned());
        self.backend.web_page(account, item).await
    }

    /// What waits for the user's decision, in the order to look at it, and what is answered until
    /// that is carried out ([`SafetyStop::answered`]); empty when there is nothing (DESIGN §6). Any admitted
    /// caller.
    async fn safety_stops(
        &self,
        account: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<Vec<SafetyStop>, DaemonError> {
        self.admit(connection, &header, false).await?;
        self.backend.safety_stops(account_id(account)?).await
    }

    /// At most `limit` files of a safety stop after the first `offset`, sorted by `name`, `folder` or
    /// `size` (DESIGN §6). Own.
    #[expect(
        clippy::too_many_arguments,
        reason = "two of them are zbus's, not the caller's"
    )]
    async fn safety_stop_files(
        &self,
        account: &str,
        stop: &str,
        offset: u32,
        limit: u32,
        sort: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<StopFilePage, DaemonError> {
        self.admit(connection, &header, true).await?;
        let account = account_id(account)?;
        let (limit, sort) = (page_limit(limit)?, choice(sort, "order")?);
        if !is_id(stop) {
            return Err(DaemonError::UnknownStop(
                "no safety stop has this id".to_owned(),
            ));
        }
        self.backend
            .safety_stop_files(account, stop.to_owned(), offset, limit, sort)
            .await
    }

    /// Answers a safety stop, for exactly its files (DESIGN §6). Own: it can move files to the trash.
    async fn resolve_safety_stop(
        &self,
        account: &str,
        stop: &str,
        choice: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<StopAnswer, DaemonError> {
        self.admit(connection, &header, true).await?;
        let account = account_id(account)?;
        let choice = known(
            self::choice(choice, "answer")?,
            &StopChoice::Unknown,
            "answer",
        )?;
        if !is_id(stop) {
            return Ok(StopAnswer::Changed);
        }
        self.backend
            .resolve_safety_stop(account, stop.to_owned(), choice)
            .await
    }

    /// Stops syncing until `Resume`, over restarts too (DESIGN §5.4). Any admitted caller.
    async fn pause(
        &self,
        account: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), DaemonError> {
        self.admit(connection, &header, false).await?;
        self.backend.pause(account_id(account)?).await
    }

    /// Goes on syncing (DESIGN §5.4). Any admitted caller.
    async fn resume(
        &self,
        account: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), DaemonError> {
        self.admit(connection, &header, false).await?;
        self.backend.resume(account_id(account)?).await
    }

    /// Opens the account's folder in the file manager (DESIGN §5.8); `activation_token` may be empty.
    /// Any admitted caller.
    async fn open_sync_root(
        &self,
        account: &str,
        activation_token: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<ShowResult, DaemonError> {
        self.admit(connection, &header, false).await?;
        self.backend
            .open_sync_root(account_id(account)?, usable_token(activation_token))
            .await
    }

    /// Shows something in the account's folder, by its path in it, in the file manager; it is never
    /// opened (DESIGN §5.8). Any admitted caller.
    async fn show_in_folder(
        &self,
        account: &str,
        path: &str,
        activation_token: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<ShowResult, DaemonError> {
        self.admit(connection, &header, false).await?;
        self.backend
            .show_in_folder(
                account_id(account)?,
                relative_path(path)?,
                usable_token(activation_token),
            )
            .await
    }

    /// Lets the account's large files go on the metered network there is now (DESIGN §5.4). Any
    /// admitted caller.
    async fn sync_anyway(
        &self,
        account: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), DaemonError> {
        self.admit(connection, &header, false).await?;
        self.backend.sync_anyway(account_id(account)?).await
    }

    /// The settings that hold for the whole of Asya Drive (DESIGN §9.7). Any admitted caller.
    async fn settings(
        &self,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<Settings, DaemonError> {
        self.admit(connection, &header, false).await?;
        self.backend.settings().await
    }

    /// Turns starting at login on or off (DESIGN §9.2). Any admitted caller.
    async fn set_start_at_login(
        &self,
        on: bool,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<StartAtLogin, DaemonError> {
        self.admit(connection, &header, false).await?;
        self.backend.set_start_at_login(on).await
    }

    /// Shows the tray icon or takes it away (DESIGN §9.2). Any admitted caller.
    async fn set_show_tray(
        &self,
        shown: bool,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), DaemonError> {
        self.admit(connection, &header, false).await?;
        self.backend.set_show_tray(shown).await
    }

    /// Keeps whether the window is light or dark (DESIGN §9.2). Any admitted caller.
    async fn set_appearance(
        &self,
        appearance: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), DaemonError> {
        self.admit(connection, &header, false).await?;
        let appearance = known(
            choice(appearance, "appearance")?,
            &Appearance::Unknown,
            "appearance",
        )?;
        self.backend.set_appearance(appearance).await
    }

    /// Whether large files wait on a metered network (DESIGN §9.3). Any admitted caller.
    async fn set_pause_on_metered(
        &self,
        on: bool,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), DaemonError> {
        self.admit(connection, &header, false).await?;
        self.backend.set_pause_on_metered(on).await
    }

    /// The page a notification or the tray asked the window for, once. Own callers only.
    async fn take_requested_page(
        &self,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<RequestedPage, DaemonError> {
        self.admit(connection, &header, true).await?;
        self.backend.take_requested_page().await
    }

    /// What "Save diagnostics" would save, to be read before it is (DESIGN §9.5). Own callers only: with
    /// the names it tells what an account syncs.
    async fn prepare_diagnostics(
        &self,
        include_names: bool,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<DiagnosticsPreview, DaemonError> {
        let caller = self.admit(connection, &header, true).await?;
        let preview = self
            .backend
            .prepare_diagnostics(caller.clone(), include_names)
            .await?;
        self.forget_if_gone(connection, &caller).await;
        Ok(preview)
    }

    /// Writes the archive of a report this connection prepared into the file the user chose. Own callers
    /// only.
    async fn save_diagnostics(
        &self,
        id: &str,
        file: files::Sent,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), DaemonError> {
        let caller = self.admit(connection, &header, true).await?;
        let id = given_token(id)?;
        self.backend
            .save_diagnostics(caller, id, self.policy.receive(file)?)
            .await
    }

    /// Stops the daemon: `Quitting` is sent, and nothing syncs until it is started again (DESIGN §4.5).
    /// Own callers only.
    async fn quit(
        &self,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), DaemonError> {
        self.admit(connection, &header, true).await?;
        self.backend.quit().await
    }

    /// Which folders become ordinary ones before the programs are removed, and how many files in them are online only
    /// (ARCHITECTURE §9). Nothing changes. Own: it has names.
    async fn before_removal(
        &self,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<Removal, DaemonError> {
        self.admit(connection, &header, true).await?;
        self.backend.before_removal().await
    }

    /// Makes them ordinary folders and stops the daemon, unless more than `online_only` files are online only
    /// (ARCHITECTURE §9). Own.
    async fn make_ready_for_removal(
        &self,
        online_only: u64,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<Removal, DaemonError> {
        self.admit(connection, &header, true).await?;
        self.backend.make_ready_for_removal(online_only).await
    }

    /// Asks GitHub whether there is a newer version, which nothing else ever does; at most 15 seconds, and
    /// another call meanwhile gets the same answer (DESIGN §21.4). Own callers only: it uses the network in
    /// the user's name.
    async fn check_new_version(
        &self,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<NewVersion, DaemonError> {
        self.admit(connection, &header, true).await?;
        self.backend.check_new_version().await
    }

    /// Ends `CheckNewVersion`, which then answers `cancelled`. Own callers only.
    async fn cancel_new_version(
        &self,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), DaemonError> {
        self.admit(connection, &header, true).await?;
        self.backend.cancel_new_version();
        Ok(())
    }

    /// As `FinishSetup`, and says how the files are to be kept (DESIGN §20.9). Own.
    async fn finish_setup_as(
        &self,
        account: &str,
        check_token: &str,
        excluded: Vec<String>,
        files: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<SetupAnswer, DaemonError> {
        let caller = self.admit(connection, &header, true).await?;
        let account = account_id(account)?;
        let files = files_mode(files)?;
        let check_token = match (check_token, files) {
            ("", FilesMode::WhenOpened) => None,
            (token, _) => Some(given_token(token)?),
        };
        let excluded = excluded_folders(excluded)?;
        let answer = self
            .backend
            .finish_setup_as(caller.clone(), account, check_token, excluded, files)
            .await?;
        self.forget_if_gone(connection, &caller).await;
        Ok(answer)
    }

    /// How the account's files are kept, and what of them is here (DESIGN §20.4, §20.5). Any admitted caller: it
    /// has no names of files.
    async fn files_here(
        &self,
        account: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<FilesHere, DaemonError> {
        self.admit(connection, &header, false).await?;
        self.backend.files_here(account_id(account)?).await
    }

    /// Changes how the account's files are kept (DESIGN §20.4). Own.
    async fn change_files(
        &self,
        account: &str,
        files: &str,
        free_up: bool,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<ChangeFilesAnswer, DaemonError> {
        self.admit(connection, &header, true).await?;
        let (account, files) = (account_id(account)?, files_mode(files)?);
        if free_up && files != FilesMode::WhenOpened {
            return Err(DaemonError::InvalidArgument(
                "space is freed only when files download as they are opened".to_owned(),
            ));
        }
        self.backend.change_files(account, files, free_up).await
    }

    /// Where the account's files can go when everything is to be kept (DESIGN §20.4): in a new folder in `folder` (a
    /// full path, or `~/…`), or, when that is empty, the place that is proposed. Changes nothing. Own: it looks into the
    /// user's folders.
    async fn place_for_files(
        &self,
        account: &str,
        folder: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<FolderCheck, DaemonError> {
        self.admit(connection, &header, true).await?;
        let account = account_id(account)?;
        if folder.len() > FOLDER_PATH_MAX {
            return Ok(FolderCheck::refused(FolderRefusal::UnusablePath));
        }
        let folder = (!folder.is_empty()).then(|| folder.to_owned());
        self.backend.place_for_files(account, folder).await
    }

    /// Keeps everything on this computer, in a folder at `path`, which `PlaceForFiles` gave (DESIGN §20.4). Own.
    async fn keep_everything_in(
        &self,
        account: &str,
        path: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<ChangeFilesAnswer, DaemonError> {
        self.admit(connection, &header, true).await?;
        let account = account_id(account)?;
        if path.is_empty() || path.len() > FOLDER_PATH_MAX {
            return Err(DaemonError::InvalidArgument(
                "the files need the path of a place to go to".to_owned(),
            ));
        }
        self.backend
            .keep_everything_in(account, path.to_owned())
            .await
    }

    /// At most `limit` of what is always kept, after the one with this path (empty: from the first) (DESIGN
    /// §20.5). Own.
    async fn list_always_kept(
        &self,
        account: &str,
        after: &str,
        limit: u32,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<AlwaysKeptPage, DaemonError> {
        self.admit(connection, &header, true).await?;
        let account = account_id(account)?;
        let after = match after {
            "" => None,
            after => Some(relative_path(after)?),
        };
        self.backend
            .list_always_kept(account, after, page_limit(limit)?)
            .await
    }

    /// Always keeps files and folders on this computer, or no longer, after `grace` seconds (DESIGN §20.5). Own.
    #[expect(
        clippy::too_many_arguments,
        reason = "two of them are zbus's, not the caller's"
    )]
    async fn set_always_kept(
        &self,
        account: &str,
        paths_are: &str,
        paths: Vec<Vec<u8>>,
        kept: bool,
        grace: u32,
        tell: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<FilesAnswer, DaemonError> {
        let caller = self.admit(connection, &header, true).await?;
        let files = named_files(account, paths_are, paths, false)?;
        let grace = grace_period(grace)?;
        let tell = told_by(tell, grace)?;
        if kept && grace != 0 {
            return Err(DaemonError::InvalidArgument(
                "always keeping something does not wait".to_owned(),
            ));
        }
        let answer = self
            .backend
            .set_always_kept(caller.clone(), files, kept, grace, tell)
            .await;
        self.forget_if_gone(connection, &caller).await;
        answer
    }

    /// Frees the space of files that are safely on the drive, after `grace` seconds; with no path of everything
    /// that isn't always kept (DESIGN §20.5). Own.
    #[expect(
        clippy::too_many_arguments,
        reason = "two of them are zbus's, not the caller's"
    )]
    async fn free_up_space(
        &self,
        account: &str,
        paths_are: &str,
        paths: Vec<Vec<u8>>,
        grace: u32,
        tell: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<FilesAnswer, DaemonError> {
        let caller = self.admit(connection, &header, true).await?;
        let grace = grace_period(grace)?;
        let tell = told_by(tell, grace)?;
        // A file manager that names nothing means nothing, not everything.
        let files = named_files(account, paths_are, paths, tell == TellBy::Answer)?;
        if files.account.is_none() && tell == TellBy::Answer {
            return Err(DaemonError::InvalidArgument(
                "say the account: how it ends is asked for by account".to_owned(),
            ));
        }
        let answer = self
            .backend
            .free_up_space(caller.clone(), files, grace, tell)
            .await;
        self.forget_if_gone(connection, &caller).await;
        answer
    }

    /// Downloads files that are online only, once (DESIGN §20.12). Own.
    async fn download_now(
        &self,
        account: &str,
        paths_are: &str,
        paths: Vec<Vec<u8>>,
        tell: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<FilesAnswer, DaemonError> {
        let caller = self.admit(connection, &header, true).await?;
        let files = named_files(account, paths_are, paths, false)?;
        let tell = told_by(tell, 0)?;
        self.backend.download_now(caller, files, tell).await
    }

    /// How a freeing of this connection's ended, or how far it is (DESIGN §20.5). Own: it has names.
    async fn freed_up(
        &self,
        account: &str,
        change: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<FreedUp, DaemonError> {
        let caller = self.admit(connection, &header, true).await?;
        self.backend
            .freed_up(caller, account_id(account)?, change_id(change)?)
            .await
    }

    /// Stops a download that runs because its file was opened (DESIGN §20.6). Own.
    async fn stop_fetch(
        &self,
        account: &str,
        fetch: u64,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), DaemonError> {
        self.admit(connection, &header, true).await?;
        self.backend.stop_fetch(account_id(account)?, fetch).await
    }

    /// The files that could not be opened (DESIGN §20.7). Own: it has a name.
    async fn files_not_opened(
        &self,
        account: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<FilesNotOpened, DaemonError> {
        self.admit(connection, &header, true).await?;
        self.backend.files_not_opened(account_id(account)?).await
    }

    /// The user has read of them (DESIGN §20.7). Own.
    async fn dismiss_files_not_opened(
        &self,
        account: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), DaemonError> {
        self.admit(connection, &header, true).await?;
        self.backend
            .dismiss_files_not_opened(account_id(account)?)
            .await
    }

    /// The libraries in the order they were added (DESIGN §22.2). Any admitted caller.
    async fn list_libraries(
        &self,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<Vec<LibrarySummary>, DaemonError> {
        self.admit(connection, &header, false).await?;
        self.backend.list_libraries().await
    }

    /// What only a library has (DESIGN §22.6, §22.8). Own: it has the site's address.
    async fn library_details(
        &self,
        library: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<LibraryDetails, DaemonError> {
        self.admit(connection, &header, true).await?;
        self.backend.library_details(account_id(library)?).await
    }

    /// Whether an account may look for sites (DESIGN §22.4). Own: it carries Microsoft's messages.
    async fn sites_access(
        &self,
        account: &str,
        again: bool,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<SitesAccessAnswer, DaemonError> {
        self.admit(connection, &header, true).await?;
        self.backend.sites_access(account_id(account)?, again).await
    }

    /// Signs an account in once more, for one permission more (DESIGN §22.4, §22.12). Own.
    async fn begin_permission(
        &self,
        account: &str,
        permission: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<String, DaemonError> {
        let caller = self.admit(connection, &header, true).await?;
        let account = account_id(account)?;
        let permission = known(
            choice(permission, "permission")?,
            &Permission::Unknown,
            "permission",
        )?;
        let id = self
            .backend
            .begin_permission(caller.clone(), account, permission)
            .await;
        self.forget_if_gone(connection, &caller).await;
        id
    }

    /// The sites that match some words, or without any those the user follows (DESIGN §22.3). Own.
    async fn find_sites(
        &self,
        account: &str,
        words: &str,
        next: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<SitePage, DaemonError> {
        let caller = self.admit(connection, &header, true).await?;
        let account = account_id(account)?;
        let next = list_goes_on(next)?;
        if words.len() > PASTED_ADDRESS_MAX {
            return Err(DaemonError::InvalidArgument(
                "that is too long to search for".to_owned(),
            ));
        }
        let page = self
            .backend
            .find_sites(caller.clone(), account, words.to_owned(), next)
            .await;
        self.forget_if_gone(connection, &caller).await;
        page
    }

    /// The libraries of a site (DESIGN §22.3). Own.
    async fn site_libraries(
        &self,
        account: &str,
        site: &str,
        next: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<SiteLibraryPage, DaemonError> {
        let caller = self.admit(connection, &header, true).await?;
        let account = account_id(account)?;
        let site = sharepoint_id(site, "site")?;
        let next = list_goes_on(next)?;
        let page = self
            .backend
            .site_libraries(caller.clone(), account, site, next)
            .await;
        self.forget_if_gone(connection, &caller).await;
        page
    }

    /// Where a pasted address leads (DESIGN §22.3). Own. The address is never logged.
    async fn look_at_address(
        &self,
        account: &str,
        address: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<AddressAnswer, DaemonError> {
        let caller = self.admit(connection, &header, true).await?;
        let account = account_id(account)?;
        if address.len() > PASTED_ADDRESS_MAX {
            return Ok(AddressAnswer::new(AddressLeadsTo::NotSharepoint));
        }
        let answer = self
            .backend
            .look_at_address(caller.clone(), account, address.to_owned())
            .await;
        self.forget_if_gone(connection, &caller).await;
        answer
    }

    /// The shortcuts in an account's own drive that lead into a library (DESIGN §22.11). Own.
    async fn library_shortcuts(
        &self,
        account: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<LibraryShortcuts, DaemonError> {
        let caller = self.admit(connection, &header, true).await?;
        self.backend
            .library_shortcuts(caller, account_id(account)?)
            .await
    }

    /// Adds a library below an account; its setup is to be finished (DESIGN §22.5). Own.
    async fn add_library(
        &self,
        account: &str,
        drive: &str,
        folder: &str,
        folder_name: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<AddLibraryAnswer, DaemonError> {
        let caller = self.admit(connection, &header, true).await?;
        let account = account_id(account)?;
        let drive = sharepoint_id(drive, "drive")?;
        let starts_with = start_folder(folder, folder_name)?;
        self.backend
            .add_library(caller, account, drive, starts_with)
            .await
    }

    /// Ends syncing a library, also one whose setup is not finished (DESIGN §22.9). Own.
    async fn stop_library(
        &self,
        library: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), DaemonError> {
        self.admit(connection, &header, true).await?;
        self.backend.stop_library(account_id(library)?).await
    }

    /// Ends a library whose setup is not finished, and leaves one that is set up by now (DESIGN §22.13). Own.
    async fn cancel_library(
        &self,
        library: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<bool, DaemonError> {
        self.admit(connection, &header, true).await?;
        self.backend.cancel_library(account_id(library)?).await
    }

    /// Tries to change files in a library again that took no changes (DESIGN §22.8). Own.
    async fn try_writing_again(
        &self,
        library: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), DaemonError> {
        self.admit(connection, &header, true).await?;
        self.backend.try_writing_again(account_id(library)?).await
    }

    /// The user has read that a library takes no changes (DESIGN §22.8). Own.
    async fn dismiss_read_only(
        &self,
        library: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), DaemonError> {
        self.admit(connection, &header, true).await?;
        self.backend.dismiss_read_only(account_id(library)?).await
    }

    /// The list of accounts or of libraries changed: one was added, removed, renamed or changed state. Ids
    /// only (none here); read `ListAccounts` and `ListLibraries` again.
    #[zbus(signal)]
    async fn accounts_changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    /// The status, storage, details, safety stops or sync folder's disk and trash of `account`
    /// changed. Ids only.
    #[zbus(signal)]
    async fn account_changed(emitter: &SignalEmitter<'_>, account: &str) -> zbus::Result<()>;

    /// The folder tree of `account`, its status or its excluded folders changed. Ids only: read
    /// what is shown again. At most about once a second while a drive is being listed.
    #[zbus(signal)]
    async fn folder_tree_changed(emitter: &SignalEmitter<'_>, account: &str) -> zbus::Result<()>;

    /// What `SyncProgress` gives for `account` changed. Ids only; at most twice a second.
    #[zbus(signal)]
    async fn sync_progress_changed(emitter: &SignalEmitter<'_>, account: &str) -> zbus::Result<()>;

    /// `Activity` has something new for `account`. Ids only; at most twice a second.
    #[zbus(signal)]
    async fn activity_changed(emitter: &SignalEmitter<'_>, account: &str) -> zbus::Result<()>;

    /// The files of `account` that do not sync changed. Ids only; at most twice a second.
    #[zbus(signal)]
    async fn sync_issues_changed(emitter: &SignalEmitter<'_>, account: &str) -> zbus::Result<()>;

    /// What `Conflicts` gives for `account` changed. Ids only; at most twice a second from syncing.
    #[zbus(signal)]
    async fn conflicts_changed(emitter: &SignalEmitter<'_>, account: &str) -> zbus::Result<()>;

    /// What of `account`'s files is on this computer changed, or what is always kept (DESIGN §20.9). Ids only; at
    /// most once a second.
    #[zbus(signal)]
    async fn files_here_changed(emitter: &SignalEmitter<'_>, account: &str) -> zbus::Result<()>;

    /// `Settings` changed. Nothing is carried: read it again.
    #[zbus(signal)]
    async fn settings_changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    /// The user asked for a page of the window: an open one takes it with `TakeRequestedPage`.
    #[zbus(signal)]
    async fn page_requested(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    /// The user quit Asya Drive: the daemon stops now, and the window with it.
    #[zbus(signal)]
    async fn quitting(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    /// A step of the sign-in `id`; sent only to the connection that started it.
    #[zbus(signal)]
    async fn sign_in_progress(
        emitter: &SignalEmitter<'_>,
        id: &str,
        step: &str,
        data: StepData,
    ) -> zbus::Result<()>;

    /// A step of the sign-out `id`; sent only to the connection that started it.
    #[zbus(signal)]
    async fn sign_out_progress(
        emitter: &SignalEmitter<'_>,
        id: &str,
        step: &str,
        data: SignOutData,
    ) -> zbus::Result<()>;

    /// The change `id`, which waited, ended; sent only to the connection that made it.
    #[zbus(signal)]
    async fn pending_change_finished(
        emitter: &SignalEmitter<'_>,
        id: &str,
        outcome: ChangeOutcome,
    ) -> zbus::Result<()>;
}

/// A signal the daemon's core asks to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// `AccountsChanged`, to every listener: the accounts or the libraries.
    AccountsChanged,
    /// `AccountChanged(account)`, to every listener: ids only.
    AccountChanged(String),
    /// `FolderTreeChanged(account)`, to every listener: ids only.
    FolderTreeChanged(String),
    /// `SyncProgressChanged(account)`, to every listener: ids only.
    SyncProgressChanged(String),
    /// `ActivityChanged(account)`, to every listener: ids only.
    ActivityChanged(String),
    /// `SyncIssuesChanged(account)`, to every listener: ids only.
    SyncIssuesChanged(String),
    /// `ConflictsChanged(account)`, to every listener: ids only.
    ConflictsChanged(String),
    /// `FilesHereChanged(account)`, to every listener: ids only. The core sends it at most once a second.
    FilesHereChanged(String),
    /// `SettingsChanged`, to every listener.
    SettingsChanged,
    /// `PageRequested`, to every listener: which page is told only to our own window.
    PageRequested,
    /// `Quitting`, to every listener.
    Quitting,
    /// `SignInProgress`, only to the connection `to`: it may carry e-mail addresses and
    /// Microsoft's messages, which are own-only (DESIGN §4.5).
    SignInProgress {
        /// The connection that started the sign-in.
        to: OwnedUniqueName,
        /// The sign-in's id.
        id: String,
        /// The step.
        step: SignInStep,
    },
    /// `SignOutProgress`, only to the connection `to`.
    SignOutProgress {
        /// The connection that started the sign-out.
        to: OwnedUniqueName,
        /// The sign-out's id.
        id: String,
        /// The step.
        step: SignOutStep,
    },
    /// `PendingChangeFinished`, only to the connection `to`.
    PendingChangeFinished {
        /// The connection that made the change.
        to: OwnedUniqueName,
        /// The change's id.
        id: String,
        /// How it ended.
        outcome: ChangeOutcome,
    },
}

#[cfg(not(target_os = "linux"))]
impl Event {
    /// The one caller it is for; `None`: everybody.
    pub(crate) fn to(&self) -> Option<&OwnedUniqueName> {
        match self {
            Self::SignInProgress { to, .. }
            | Self::SignOutProgress { to, .. }
            | Self::PendingChangeFinished { to, .. } => Some(to),
            _ => None,
        }
    }
}

/// Sends `event` on `connection` from the daemon's object.
///
/// # Errors
///
/// When the signal cannot be built or sent (the connection closed).
pub async fn emit(connection: &Connection, event: Event) -> zbus::Result<()> {
    let emitter = SignalEmitter::new(connection, OBJECT_PATH)?;
    match event {
        Event::AccountsChanged => DaemonInterface::accounts_changed(&emitter).await,
        Event::AccountChanged(account) => {
            DaemonInterface::account_changed(&emitter, &account).await
        }
        Event::FolderTreeChanged(account) => {
            DaemonInterface::folder_tree_changed(&emitter, &account).await
        }
        Event::SyncProgressChanged(account) => {
            DaemonInterface::sync_progress_changed(&emitter, &account).await
        }
        Event::ActivityChanged(account) => {
            DaemonInterface::activity_changed(&emitter, &account).await
        }
        Event::SyncIssuesChanged(account) => {
            DaemonInterface::sync_issues_changed(&emitter, &account).await
        }
        Event::ConflictsChanged(account) => {
            DaemonInterface::conflicts_changed(&emitter, &account).await
        }
        Event::FilesHereChanged(account) => {
            DaemonInterface::files_here_changed(&emitter, &account).await
        }
        Event::SettingsChanged => DaemonInterface::settings_changed(&emitter).await,
        Event::PageRequested => DaemonInterface::page_requested(&emitter).await,
        Event::Quitting => DaemonInterface::quitting(&emitter).await,
        Event::SignInProgress { to, id, step } => {
            let emitter = emitter.set_destination(BusName::from(to));
            let (step, data) = step.to_wire();
            DaemonInterface::sign_in_progress(&emitter, &id, &step, data).await
        }
        Event::SignOutProgress { to, id, step } => {
            let emitter = emitter.set_destination(BusName::from(to));
            let (step, data) = step.to_wire();
            DaemonInterface::sign_out_progress(&emitter, &id, &step, data).await
        }
        Event::PendingChangeFinished { to, id, outcome } => {
            let emitter = emitter.set_destination(BusName::from(to));
            DaemonInterface::pending_change_finished(&emitter, &id, outcome).await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        DaemonInterface, LogAs, REFUSALS_AT_INFO, REFUSALS_WINDOW, REFUSED_REMEMBERED, Refusals,
        choice,
    };
    use crate::types::{Page, WhenStoreUnreachable};
    #[cfg(unix)]
    use crate::{
        ERROR_PREFIX, INTERFACE, OBJECT_PATH,
        error::{SERVICE_ANSWERS, error_name},
    };
    use std::time::{Duration, Instant};
    use zbus::object_server::Interface;
    #[cfg(unix)]
    use zbus::{Guid, Variant, connection::Builder};

    /// A caller gone by the time its call returns is forgotten; one still there is not.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn what_a_caller_started_does_not_outlive_it() {
        let bus = asya_drive_test_bus::TestBus::builder().start_or_fail();
        let connection = bus.connect().await.unwrap();
        let fake = std::sync::Arc::new(crate::testing::FakeBackend::default());
        let daemon = DaemonInterface::with_fake("1.0.0", std::sync::Arc::clone(&fake));
        let present: zbus::names::OwnedUniqueName = connection.unique_name().unwrap().to_owned();
        daemon.forget_if_gone(&connection, &present).await;
        assert_eq!(fake.state().calls, Vec::<String>::new());

        let other = bus.connect().await.unwrap();
        let gone: zbus::names::OwnedUniqueName = other.unique_name().unwrap().to_owned();
        drop(other);
        let bus_proxy = zbus::fdo::DBusProxy::new(&connection).await.unwrap();
        for _ in 0..500 {
            let name = zbus::names::BusName::from(gone.as_ref());
            if !bus_proxy.name_has_owner(name).await.unwrap() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        daemon.forget_if_gone(&connection, &gone).await;
        assert_eq!(fake.state().calls, ["CallerLeft()"]);
        assert_eq!(fake.state().callers, [Some(gone.to_string())]);
    }

    fn unique(name: &str) -> zbus::names::OwnedUniqueName {
        zbus::names::UniqueName::try_from(name).unwrap().into()
    }

    #[test]
    fn a_refused_caller_is_logged_at_info_once() {
        let mut refusals = Refusals::default();
        let now = Instant::now();
        assert_eq!(refusals.log_as(&unique(":1.7"), now), LogAs::Info);
        assert_eq!(refusals.log_as(&unique(":1.7"), now), LogAs::Debug);
        // Nor in a later window.
        assert_eq!(
            refusals.log_as(&unique(":1.7"), now + REFUSALS_WINDOW),
            LogAs::Debug
        );
        assert_eq!(refusals.log_as(&unique(":1.8"), now), LogAs::Info);
        // What is remembered is bounded.
        for n in 0..=REFUSED_REMEMBERED {
            refusals.log_as(&unique(&format!(":2.{n}")), now);
        }
        assert!(refusals.callers.len() <= REFUSED_REMEMBERED);
    }

    /// A program that connects again for every call is a new caller each time: all of them
    /// together get a few lines per window.
    #[test]
    fn callers_that_keep_coming_back_cannot_fill_the_journal() {
        let mut refusals = Refusals::default();
        let start = Instant::now();
        let mut lines = 0;
        for n in 0..20_000_u32 {
            // 20,000 connections in just under an hour: six windows.
            let now = start + Duration::from_millis(u64::from(n) * 179);
            if refusals.log_as(&unique(&format!(":3.{n}")), now) != LogAs::Debug {
                lines += 1;
            }
        }
        assert_eq!(lines, 6 * REFUSALS_AT_INFO);
    }

    #[test]
    fn the_object_implements_the_published_interface() {
        assert_eq!(DaemonInterface::name().as_str(), crate::INTERFACE);
    }

    #[test]
    fn the_object_reports_the_constants_it_was_given() {
        let daemon = DaemonInterface::for_tests("1.2.3-test");
        assert_eq!(daemon.version(), "1.2.3-test");
        assert_eq!(daemon.redirect_uri(), "http://localhost");
        assert_eq!(daemon.install_kind(), "source");
        assert_eq!(daemon.released_at(), 0);
        assert_eq!(
            daemon.providers(),
            [("onedrive".to_owned(), "OneDrive".to_owned())]
        );
    }

    #[test]
    fn choices_are_read_by_their_names_only() {
        assert_eq!(choice::<Page>("account", "page").unwrap(), Page::Account);
        assert_eq!(
            choice::<WhenStoreUnreachable>("defer", "choice").unwrap(),
            WhenStoreUnreachable::Defer
        );
        assert!(choice::<Page>("Account", "page").is_err());
        assert!(choice::<Page>("", "page").is_err());
        assert!(choice::<Page>(&"a".repeat(100), "page").is_err());
    }

    #[test]
    fn folder_arguments_are_bounded() {
        assert_eq!(super::item_id("").unwrap(), None);
        assert_eq!(super::item_id("A!1").unwrap().as_deref(), Some("A!1"));
        assert!(super::item_id("A 1").is_err());
        assert!(super::page_limit(0).is_err());
        assert_eq!(super::page_limit(500).unwrap(), 500);
        assert!(super::page_limit(501).is_err());
        let path = |levels: usize, bytes: usize| vec!["a".repeat(bytes); levels];
        assert!(super::folder_path(Vec::new()).is_ok());
        assert!(super::folder_path(path(super::PATH_LEVELS_MAX, 1)).is_ok());
        assert!(super::folder_path(path(super::PATH_LEVELS_MAX + 1, 1)).is_err());
        assert!(super::folder_path(path(1, super::PATH_BYTES_MAX)).is_ok());
        assert!(super::folder_path(path(2, super::PATH_BYTES_MAX / 2 + 1)).is_err());
    }

    #[test]
    fn arguments_about_conflicts_are_bounded() {
        assert_eq!(super::conflict_id(1).unwrap(), 1);
        for unknown in [0, u64::MAX, i64::MAX.unsigned_abs() + 1] {
            assert!(super::conflict_id(unknown).is_err(), "{unknown}");
        }
        assert!(super::conflict_ids(vec![1; super::CONFLICTS_MAX]).is_ok());
        for ids in [Vec::new(), vec![1, 0], vec![1; super::CONFLICTS_MAX + 1]] {
            assert!(super::conflict_ids(ids).is_err());
        }
        assert!(super::generation(&"0a".repeat(32)).is_ok());
        for odd in ["", "a b", "a\nb", "é", &"a".repeat(129)] {
            assert!(super::generation(odd).is_err(), "{odd}");
        }
        assert_eq!(super::grace_period(60).unwrap(), 60);
        assert!(super::grace_period(61).is_err());
    }

    #[test]
    fn arguments_of_syncing_are_bounded() {
        assert!(super::given_token("0123456789abcdef0123456789abcdef").is_ok());
        assert!(super::given_token("").is_err());
        assert_eq!(super::issue_id("").unwrap(), None);
        assert!(super::issue_id(&"a".repeat(super::ISSUE_ID_MAX)).is_ok());
        assert!(super::issue_id(&"a".repeat(super::ISSUE_ID_MAX + 1)).is_err());
        let many = |count| vec!["1AbC".to_owned(); count];
        assert!(super::documents(many(super::DOCUMENTS_MAX)).is_ok());
        assert!(super::documents(many(super::DOCUMENTS_MAX + 1)).is_err());
        assert!(super::documents(Vec::new()).is_err());
        assert!(super::documents(vec!["1AbC".to_owned(), "a b".to_owned()]).is_err());
        assert_eq!(super::usable_token("t").as_deref(), Some("t"));
        for unusable in ["", "a\nb", "é", &"a".repeat(513)] {
            assert_eq!(super::usable_token(unusable), None);
        }
        assert!(super::relative_path("a/../b").is_err());
        assert!(super::excluded_folders(vec!["A!1".to_owned()]).is_ok());
        assert!(super::excluded_folders(vec!["a b".to_owned()]).is_err());
    }

    #[test]
    fn arguments_about_libraries_are_bounded() {
        let longest = "a".repeat(super::ITEM_NAME_MAX);
        assert_eq!(
            super::sharepoint_id("example.sharepoint.com,1,2", "site").unwrap(),
            "example.sharepoint.com,1,2"
        );
        for odd in ["", "a b", "a\nb", "é", &"a".repeat(513)] {
            assert!(super::sharepoint_id(odd, "drive").is_err(), "{odd}");
        }
        assert_eq!(super::list_goes_on("").unwrap(), None);
        let word = "0123456789abcdef0123456789abcdef";
        assert_eq!(super::list_goes_on(word).unwrap().as_deref(), Some(word));
        // An address of Microsoft's never goes through here.
        assert!(super::list_goes_on("https://graph.microsoft.com/v1.0/sites?a").is_err());

        assert_eq!(super::start_folder("", "").unwrap(), None);
        let folder = super::start_folder("01A", "").unwrap().unwrap();
        assert_eq!((folder.id.as_str(), folder.name), ("01A", None));
        let folder = super::start_folder("01A", &longest).unwrap().unwrap();
        assert_eq!(folder.name.as_deref(), Some(longest.as_str()));
        for (id, name) in [
            ("", "Plans"),
            ("a b", "Plans"),
            ("01A", &*format!("{longest}a")),
        ] {
            assert!(super::start_folder(id, name).is_err(), "{id}");
        }
    }

    /// The standard interface of property reads and writes.
    #[cfg(unix)]
    const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

    /// The `name` attributes of the `<kind …>` elements of introspection XML.
    fn members<'a>(xml: &'a str, kind: &str) -> Vec<&'a str> {
        let opening = format!("<{kind} name=\"");
        xml.match_indices(&opening)
            .filter_map(|(start, _)| {
                let rest = &xml[start + opening.len()..];
                rest.find('"').map(|end| &rest[..end])
            })
            .collect()
    }

    /// Every method, with arguments of the right types.
    pub(crate) const METHODS: &[&str] = &[
        "ListAccounts",
        "AccountStatus",
        "AccountStorage",
        "AccountDetails",
        "AccountProblem",
        "CheckNow",
        "CheckSecretStore",
        "UnlockKeyring",
        "BeginSignIn",
        "BeginDeviceSignIn",
        "CancelSignIn",
        "SignInAddress",
        "SubmitSignInAddress",
        "ReadClientFile",
        "CheckClient",
        "UseClientOf",
        "DropClient",
        "BeginSignInWithClient",
        "SetClient",
        "GooglePage",
        "ReauthenticateAccount",
        "ReauthenticateWithDeviceCode",
        "SetClientId",
        "RenameAccount",
        "SignOut",
        "CancelSignOut",
        "ReportView",
        "FolderTreeStatus",
        "FolderTreeSummary",
        "ListRemoteFolders",
        "FindRemoteFolder",
        "ListUnusableItems",
        "Selection",
        "SetSelection",
        "ListRemoteOthers",
        "PreviewSelection",
        "ApplySelection",
        "PendingSelection",
        "HoldPendingChange",
        "ReleasePendingChange",
        "CommitPendingChange",
        "CancelPendingChange",
        "DismissTreeNotice",
        "ProposedSyncRoot",
        "CheckSyncRoot",
        "FinishSetup",
        "LocateSyncRoot",
        "UseSyncRoot",
        "DownloadAgain",
        "ContinueWithFolder",
        "PrepareAdoptDrive",
        "AdoptReplacedDrive",
        "AdoptDriveInFolder",
        "SyncBothWays",
        "SyncRootStatus",
        "SyncProgress",
        "Activity",
        "SyncIssues",
        "SyncIssueItems",
        "Conflicts",
        "KeepConflictVersion",
        "ReviewConflict",
        "ReviewConflicts",
        "RetrySyncIssues",
        "DismissSyncIssues",
        "DismissTrashNotices",
        "DismissNotices",
        "AnswerDeletedLinks",
        "RestoreDocuments",
        "WebPage",
        "SafetyStops",
        "SafetyStopFiles",
        "ResolveSafetyStop",
        "Pause",
        "Resume",
        "OpenSyncRoot",
        "ShowInFolder",
        "SyncAnyway",
        "Settings",
        "SetStartAtLogin",
        "SetShowTray",
        "SetAppearance",
        "SetPauseOnMetered",
        "TakeRequestedPage",
        "PrepareDiagnostics",
        "SaveDiagnostics",
        "Quit",
        "BeforeRemoval",
        "MakeReadyForRemoval",
        "CheckNewVersion",
        "CancelNewVersion",
        "FinishSetupAs",
        "FilesHere",
        "ChangeFiles",
        "PlaceForFiles",
        "KeepEverythingIn",
        "ListAlwaysKept",
        "SetAlwaysKept",
        "FreeUpSpace",
        "DownloadNow",
        "FreedUp",
        "StopFetch",
        "FilesNotOpened",
        "DismissFilesNotOpened",
        "ListLibraries",
        "LibraryDetails",
        "SitesAccess",
        "BeginPermission",
        "FindSites",
        "SiteLibraries",
        "LookAtAddress",
        "LibraryShortcuts",
        "AddLibrary",
        "StopLibrary",
        "CancelLibrary",
        "TryWritingAgain",
        "DismissReadOnly",
    ];

    #[test]
    fn the_interface_has_exactly_the_members_whose_errors_are_tested() {
        // A new method, property or signal changes this list: it comes with its error cases in
        // `every_error_the_interface_returns_is_named_as_the_daemons_or_its_object_servers`
        // and in the bus tests (`tests/interface.rs`), and its own errors named under
        // `ERROR_PREFIX`.
        let mut xml = String::new();
        DaemonInterface::for_tests("1").introspect_to_writer(&mut xml, 0);
        let mut methods = members(&xml, "method");
        methods.sort_unstable();
        let mut expected = METHODS.to_vec();
        expected.sort_unstable();
        assert_eq!(methods, expected, "{xml}");
        let mut signals = members(&xml, "signal");
        signals.sort_unstable();
        assert_eq!(
            signals,
            [
                "AccountChanged",
                "AccountsChanged",
                "ActivityChanged",
                "ConflictsChanged",
                "FilesHereChanged",
                "FolderTreeChanged",
                "PageRequested",
                "PendingChangeFinished",
                "Quitting",
                "SettingsChanged",
                "SignInProgress",
                "SignOutProgress",
                "SyncIssuesChanged",
                "SyncProgressChanged"
            ],
            "{xml}"
        );
        let mut properties = members(&xml, "property");
        properties.sort_unstable();
        assert_eq!(
            properties,
            [
                "InstallKind",
                "Providers",
                "RedirectUri",
                "ReleasedAt",
                "Version"
            ],
            "{xml}"
        );
    }

    /// The arguments each method is called with in the error test: the right types, so only
    /// the daemon's own checks can refuse them.
    #[cfg(unix)]
    async fn call(client: &zbus::Connection, method: &str) -> zbus::Result<zbus::message::Message> {
        let id = "0123456789abcdef0123456789abcdef";
        let send = async |body: &(dyn erased::Body + Sync)| body.send(client, method).await;
        match method {
            "ListAccounts" | "CheckSecretStore" | "UnlockKeyring" | "Settings"
            | "TakeRequestedPage" | "Quit" | "BeforeRemoval" | "CheckNewVersion"
            | "CancelNewVersion" => send(&()).await,
            "MakeReadyForRemoval" => send(&(5_u64,)).await,
            "SetStartAtLogin" | "SetShowTray" | "SetPauseOnMetered" | "PrepareDiagnostics" => {
                send(&(true,)).await
            }
            "SaveDiagnostics" => send(&(id, zbus::Fd::from(&std::io::stdin()))).await,
            "SetAppearance" => send(&("dark",)).await,
            "AccountStatus"
            | "AccountStorage"
            | "AccountDetails"
            | "AccountProblem"
            | "CheckNow"
            | "CancelSignIn"
            | "SignInAddress"
            | "UseClientOf"
            | "DropClient"
            | "ReauthenticateAccount"
            | "CancelSignOut"
            | "FolderTreeStatus"
            | "FolderTreeSummary"
            | "Selection"
            | "PendingSelection"
            | "HoldPendingChange"
            | "ReleasePendingChange"
            | "CommitPendingChange"
            | "CancelPendingChange"
            | "DismissTreeNotice"
            | "ProposedSyncRoot"
            | "DownloadAgain"
            | "PrepareAdoptDrive"
            | "SyncBothWays"
            | "SyncRootStatus"
            | "SyncProgress"
            | "SyncIssues"
            | "SafetyStops"
            | "SyncAnyway"
            | "Pause"
            | "Resume" => send(&(id,)).await,
            "CheckSyncRoot" | "LocateSyncRoot" => send(&(id, "~/OneDrive")).await,
            "FinishSetup" => send(&(id, id, [].as_slice() as &[&str])).await,
            "UseSyncRoot" | "AdoptReplacedDrive" | "AdoptDriveInFolder" | "SetClient" => {
                send(&(id, id)).await
            }
            "ContinueWithFolder" => send(&(id, 12_u64, false)).await,
            "Activity" | "Conflicts" => send(&(id, 0_u64, 10_u32)).await,
            "SyncIssueItems" => send(&(id, "in_use", "fix", "", 10_u32)).await,
            "KeepConflictVersion" => send(&(id, 1_u64, id, "remote", 8_u32)).await,
            "ReviewConflict" => send(&(id, 1_u64, 8_u32)).await,
            "ReviewConflicts" => send(&(id, [1_u64].as_slice(), 8_u32)).await,
            "RetrySyncIssues" | "DismissSyncIssues" => send(&(id, "in_use")).await,
            "DismissTrashNotices" => send(&(id, 1_i64)).await,
            "DismissNotices" => send(&(id, "overtaken", 1_i64)).await,
            "AnswerDeletedLinks" => send(&(id, ["1AbC"].as_slice(), "trash")).await,
            "RestoreDocuments" => send(&(id, ["1AbC"].as_slice())).await,
            "WebPage" | "OpenSyncRoot" => send(&(id, "")).await,
            "SafetyStopFiles" => send(&(id, id, 0_u32, 10_u32, "name")).await,
            "ResolveSafetyStop" => send(&(id, id, "keep_here")).await,
            "ShowInFolder" => send(&(id, "a/b", "")).await,
            "ListRemoteFolders" | "ListRemoteOthers" => send(&(id, "", "", "", 10_u32)).await,
            "PreviewSelection" => {
                send(&(id, ["A!1"].as_slice(), [].as_slice() as &[&str], "")).await
            }
            "ApplySelection" => {
                send(&(id, ["A!1"].as_slice(), [].as_slice() as &[&str], 8_u32)).await
            }
            "FindRemoteFolder" => send(&(id, ["Documents"].as_slice())).await,
            "ListUnusableItems" => send(&(id, "", 10_u32)).await,
            "SetSelection" => send(&(id, ["A!1"].as_slice())).await,
            "BeginSignIn" | "BeginDeviceSignIn" => send(&("onedrive", "")).await,
            "ReauthenticateWithDeviceCode" | "SetClientId" | "SubmitSignInAddress" => {
                send(&(id, "")).await
            }
            "ReadClientFile" => send(&(zbus::Fd::from(&std::io::stdin()),)).await,
            "CheckClient" => send(&("", zbus::Fd::from(&std::io::stdin()))).await,
            "BeginSignInWithClient" => send(&("google", id)).await,
            "GooglePage" => send(&(id, "", "clients")).await,
            "RenameAccount" => send(&(id, "Personal")).await,
            "SignOut" => send(&(id, "refuse")).await,
            "ReportView" => send(&(id, "account", true)).await,
            other => call_for_files(client, other).await,
        }
    }

    /// The same for the methods of files on demand.
    #[cfg(unix)]
    async fn call_for_files(
        client: &zbus::Connection,
        method: &str,
    ) -> zbus::Result<zbus::message::Message> {
        let id = "0123456789abcdef0123456789abcdef";
        let send = async |body: &(dyn erased::Body + Sync)| body.send(client, method).await;
        match method {
            "FilesHere" | "FilesNotOpened" | "DismissFilesNotOpened" => send(&(id,)).await,
            "FinishSetupAs" => send(&(id, id, [].as_slice() as &[&str], "when_opened")).await,
            "ChangeFiles" => send(&(id, "when_opened", false)).await,
            "PlaceForFiles" | "KeepEverythingIn" => send(&(id, "/home/ada/Files")).await,
            "ListAlwaysKept" => send(&(id, "", 10_u32)).await,
            "SetAlwaysKept" => {
                let paths = [b"/a".to_vec()];
                send(&(id, "drive", paths.as_slice(), true, 0_u32, "answer")).await
            }
            "FreeUpSpace" => {
                let paths = [b"/a".to_vec()];
                send(&(id, "drive", paths.as_slice(), 0_u32, "answer")).await
            }
            "DownloadNow" => {
                let paths = [b"/a".to_vec()];
                send(&(id, "drive", paths.as_slice(), "answer")).await
            }
            "FreedUp" => send(&(id, id)).await,
            "StopFetch" => send(&(id, 1_u64)).await,
            other => call_for_libraries(client, other).await,
        }
    }

    /// The same for the methods of libraries.
    #[cfg(unix)]
    async fn call_for_libraries(
        client: &zbus::Connection,
        method: &str,
    ) -> zbus::Result<zbus::message::Message> {
        let id = "0123456789abcdef0123456789abcdef";
        let send = async |body: &(dyn erased::Body + Sync)| body.send(client, method).await;
        match method {
            "ListLibraries" => send(&()).await,
            "LibraryDetails" | "LibraryShortcuts" | "StopLibrary" | "CancelLibrary"
            | "TryWritingAgain" | "DismissReadOnly" => send(&(id,)).await,
            "SitesAccess" => send(&(id, true)).await,
            "BeginPermission" => send(&(id, "sites")).await,
            "FindSites" => send(&(id, "marketing", "")).await,
            "SiteLibraries" => send(&(id, "example.sharepoint.com,1,2", "")).await,
            "LookAtAddress" => send(&(id, "https://example.sharepoint.com/sites/marketing")).await,
            "AddLibrary" => send(&(id, "b!abc", "01A", "Plans")).await,
            other => panic!("no arguments for {other}"),
        }
    }

    /// Message bodies of different types behind one reference.
    #[cfg(unix)]
    mod erased {
        use crate::{INTERFACE, OBJECT_PATH};
        use std::{future::Future, pin::Pin};

        pub(super) trait Body {
            fn send<'a>(
                &'a self,
                client: &'a zbus::Connection,
                method: &'a str,
            ) -> Pin<Box<dyn Future<Output = zbus::Result<zbus::message::Message>> + 'a>>;
        }

        impl<T> Body for T
        where
            T: serde::Serialize + zbus::zvariant::DynamicType + Sync,
        {
            fn send<'a>(
                &'a self,
                client: &'a zbus::Connection,
                method: &'a str,
            ) -> Pin<Box<dyn Future<Output = zbus::Result<zbus::message::Message>> + 'a>>
            {
                Box::pin(client.call_method(None::<()>, OBJECT_PATH, Some(INTERFACE), method, self))
            }
        }
    }

    /// The names are the same on every system; this pair of sockets is not there on Windows.
    #[cfg(unix)]
    #[tokio::test]
    async fn every_error_the_interface_returns_is_named_as_the_daemons_or_its_object_servers() {
        let (server_socket, client_socket) = std::os::unix::net::UnixStream::pair().unwrap();
        let server = Builder::unix_stream(server_socket)
            .p2p()
            .server(Guid::generate())
            .serve_at(OBJECT_PATH, DaemonInterface::for_tests("1"))
            .build();
        let client = Builder::unix_stream(client_socket).p2p().build();
        let (server, client) = tokio::join!(server, client);
        let (_server, client) = (server.unwrap(), client.unwrap());

        let mut calls: Vec<(String, zbus::Result<zbus::message::Message>)> = vec![
            (
                "an unknown property".to_owned(),
                client
                    .call_method(
                        None::<()>,
                        OBJECT_PATH,
                        Some(PROPERTIES),
                        "Get",
                        &(INTERFACE, "Nope"),
                    )
                    .await,
            ),
            (
                "setting the read-only version".to_owned(),
                client
                    .call_method(
                        None::<()>,
                        OBJECT_PATH,
                        Some(PROPERTIES),
                        "Set",
                        &(INTERFACE, "Version", Variant::from("2")),
                    )
                    .await,
            ),
            (
                "a property read with wrong arguments".to_owned(),
                client
                    .call_method(None::<()>, OBJECT_PATH, Some(PROPERTIES), "Get", &(7_u32,))
                    .await,
            ),
            (
                "an unknown method".to_owned(),
                client
                    .call_method(None::<()>, OBJECT_PATH, Some(INTERFACE), "Nope", &())
                    .await,
            ),
            (
                "an unknown interface".to_owned(),
                client
                    .call_method(
                        None::<()>,
                        OBJECT_PATH,
                        Some("org.example.Nope"),
                        "Ping",
                        &(),
                    )
                    .await,
            ),
            (
                "an unknown object".to_owned(),
                client
                    .call_method(None::<()>, "/nope", Some(INTERFACE), "Ping", &())
                    .await,
            ),
        ];
        // Every method from a peer the bus does not vouch for (no sender): refused under our
        // prefix. With arguments of the wrong type: the object server's own answer.
        for method in METHODS {
            calls.push((
                format!("{method} without a sender"),
                call(&client, method).await,
            ));
            calls.push((
                format!("{method} with wrong arguments"),
                client
                    .call_method(None::<()>, OBJECT_PATH, Some(INTERFACE), *method, &(7_u32,))
                    .await,
            ));
        }
        for (case, result) in calls {
            let Err(error) = result else {
                panic!("{case}: succeeded");
            };
            let name = error_name(&error).unwrap_or_else(|| panic!("{case}: {error:?}"));
            assert!(
                name.starts_with(ERROR_PREFIX) || SERVICE_ANSWERS.contains(&name.as_str()),
                "{case}: {name}"
            );
            if case.ends_with("without a sender") {
                assert_eq!(name, crate::NOT_ALLOWED, "{case}");
            }
        }
    }
}
