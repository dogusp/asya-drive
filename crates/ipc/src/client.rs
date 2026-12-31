//! The client side of the daemon's interface: starting the daemon, the client the window and the
//! CLI call it through once its owner is checked ([`crate::OwnerCheck`]), and a watch on whether
//! it runs.

use std::{
    pin::Pin,
    task::{Context, Poll},
    time::Duration,
};

use futures_core::Stream;
use zbus::{
    Connection, MatchRule, Message, MessageStream, OwnedVariant, Proxy, message, proxy,
    proxy::{CacheProperties, MethodFlags},
};

use crate::{
    BorrowedFile, CheckedOwner, Error, INTERFACE, OBJECT_PATH, OwnerCheck, OwnerError, Route,
    error::{BUS_ERRORS, SERVICE_ANSWERS, error_name},
    files, open_route, start_daemon,
    types::{
        AccountDetails, AccountProblem, AccountStatus, AccountStorage, AccountSummary,
        ActivityPage, AddLibraryAnswer, AddressAnswer, AdoptResult, AlwaysKeptPage, Appearance,
        ChangeFilesAnswer, ChangeOutcome, ChangeStep, ClientCheck, ClientDraft, ConflictAnswer,
        ConflictPage, DiagnosticsPreview, DriveAdoption, FilesAnswer, FilesHere, FilesMode,
        FilesNotOpened, FolderCheck, FolderTreeStatus, FolderTreeSummary, FoundFolder, FreedUp,
        GooglePage, InstallKind, IssueGroup, IssuePage, IssueSection, KeptVersion, LibraryDetails,
        LibraryShortcuts, LibrarySummary, LinkAnswer, NewVersion, Page, PastedAddress, PathsAre,
        PendingSelection, Permission, RemoteFolderPage, RemoteOtherPage, Removal, RenameResult,
        RequestedPage, SafetyStop, SecretStoreState, Selection, SelectionAnswer, SelectionPreview,
        Settings, SetupAnswer, ShowResult, SignInStep, SignOutData, SiteLibraryPage, SitePage,
        SitesAccessAnswer, StartAtLogin, StartFolder, StepData, StopAnswer, StopChoice,
        StopFilePage, StopSort, SyncIssues, SyncProgress, SyncRootStatus, TellBy, UnusableItemPage,
        WhenStoreUnreachable, check_paths,
    },
};

/// The standard interface every property read goes through.
const PROPERTIES_INTERFACE: &str = "org.freedesktop.DBus.Properties";

/// The daemon's interface as its clients see it.
///
/// The `proxy` macro turns this trait into [`DaemonProxy`], a proxy with a property cache and
/// change streams. It has no default destination: [`DaemonClient::proxy`] addresses it to the
/// checked owner, and only the tests of the daemon itself address the well-known name. The trait
/// itself is not meant to be implemented.
#[proxy(
    interface = "io.github.dogusp.AsyaDrive.Daemon1",
    default_path = "/io/github/dogusp/AsyaDrive/Daemon"
)]
pub trait Daemon {
    /// The daemon's version, as in its `Cargo.toml`. It never changes while a daemon runs.
    #[zbus(property(emits_changed_signal = "const"))]
    fn version(&self) -> zbus::Result<String>;

    /// The providers accounts can be added for, `(id, name)`.
    #[zbus(property(emits_changed_signal = "const"))]
    fn providers(&self) -> zbus::Result<Vec<(String, String)>>;

    /// The redirect address a user's own client id registers.
    #[zbus(property(emits_changed_signal = "const"))]
    fn redirect_uri(&self) -> zbus::Result<String>;

    /// The package this Asya Drive came in.
    #[zbus(property(emits_changed_signal = "const"))]
    fn install_kind(&self) -> zbus::Result<String>;

    /// The day this version was released, in seconds since 1970; 0 for one that was not.
    #[zbus(property(emits_changed_signal = "const"))]
    fn released_at(&self) -> zbus::Result<i64>;

    /// The accounts, in the order added.
    #[zbus(no_autostart)]
    fn list_accounts(&self) -> zbus::Result<Vec<AccountSummary>>;

    /// An account's status.
    #[zbus(no_autostart)]
    fn account_status(&self, account: &str) -> zbus::Result<AccountStatus>;

    /// An account's storage.
    #[zbus(no_autostart)]
    fn account_storage(&self, account: &str) -> zbus::Result<AccountStorage>;

    /// An account's details.
    #[zbus(no_autostart)]
    fn account_details(&self, account: &str) -> zbus::Result<AccountDetails>;

    /// What stands behind an account's error state.
    #[zbus(no_autostart)]
    fn account_problem(&self, account: &str) -> zbus::Result<AccountProblem>;

    /// Checks an account's sign-in and storage now.
    #[zbus(no_autostart)]
    fn check_now(&self, account: &str) -> zbus::Result<()>;

    /// What the password store can do now.
    #[zbus(no_autostart)]
    fn check_secret_store(&self) -> zbus::Result<SecretStoreState>;

    /// Asks the password store to unlock or create its keyring.
    #[zbus(no_autostart)]
    fn unlock_keyring(&self) -> zbus::Result<()>;

    /// Starts adding an account; `client_id` empty for the built-in one.
    #[zbus(no_autostart)]
    fn begin_sign_in(&self, provider: &str, client_id: &str) -> zbus::Result<String>;

    /// Starts adding an account with a device code; `client_id` empty for the built-in one.
    #[zbus(no_autostart)]
    fn begin_device_sign_in(&self, provider: &str, client_id: &str) -> zbus::Result<String>;

    /// Starts signing an account in again with a device code; `client_id` empty for the one it has.
    #[zbus(no_autostart)]
    fn reauthenticate_with_device_code(
        &self,
        account: &str,
        client_id: &str,
    ) -> zbus::Result<String>;

    /// Stops a sign-in this connection started.
    #[zbus(no_autostart)]
    fn cancel_sign_in(&self, id: &str) -> zbus::Result<()>;

    /// The address of a sign-in this connection started.
    #[zbus(no_autostart)]
    fn sign_in_address(&self, id: &str) -> zbus::Result<String>;

    /// Goes on with a sign-in from the address the browser of another device ended at.
    #[zbus(no_autostart)]
    fn submit_sign_in_address(&self, id: &str, address: &str) -> zbus::Result<PastedAddress>;

    /// Reads the file of a client made at Google.
    #[zbus(no_autostart)]
    fn read_client_file(&self, file: files::Handed<'_>) -> zbus::Result<ClientDraft>;

    /// Checks a client of Google's as it was typed.
    #[zbus(no_autostart)]
    fn check_client(&self, client_id: &str, secret: files::Handed<'_>)
    -> zbus::Result<ClientCheck>;

    /// Keeps the client an account signs in with for another one.
    #[zbus(no_autostart)]
    fn use_client_of(&self, account: &str) -> zbus::Result<ClientDraft>;

    /// Forgets a client kept for this connection.
    #[zbus(no_autostart)]
    fn drop_client(&self, draft: &str) -> zbus::Result<()>;

    /// Starts adding an account with a client of the user's own.
    #[zbus(no_autostart)]
    fn begin_sign_in_with_client(&self, provider: &str, draft: &str) -> zbus::Result<String>;

    /// Gives an account another client of the user's own, or its client another secret.
    #[zbus(no_autostart)]
    fn set_client(&self, account: &str, draft: &str) -> zbus::Result<String>;

    /// The address of a page of Google's.
    #[zbus(no_autostart)]
    fn google_page(&self, account: &str, draft: &str, page: &str) -> zbus::Result<String>;

    /// Starts signing an account in again.
    #[zbus(no_autostart)]
    fn reauthenticate_account(&self, account: &str) -> zbus::Result<String>;

    /// Starts signing an account in with another client id (empty: the built-in one).
    #[zbus(no_autostart)]
    fn set_client_id(&self, account: &str, client_id: &str) -> zbus::Result<String>;

    /// Renames an account.
    #[zbus(no_autostart)]
    fn rename_account(&self, account: &str, name: &str) -> zbus::Result<RenameResult>;

    /// Starts signing an account out.
    #[zbus(no_autostart)]
    fn sign_out(&self, account: &str, when_store_unreachable: &str) -> zbus::Result<String>;

    /// Stops a sign-out this connection started.
    #[zbus(no_autostart)]
    fn cancel_sign_out(&self, id: &str) -> zbus::Result<()>;

    /// What the window shows.
    #[zbus(no_autostart)]
    fn report_view(&self, account: &str, page: &str, focused: bool) -> zbus::Result<()>;

    /// How far an account's folder tree can be trusted.
    #[zbus(no_autostart)]
    fn folder_tree_status(&self, account: &str) -> zbus::Result<FolderTreeStatus>;

    /// The size of an account's folder tree.
    #[zbus(no_autostart)]
    fn folder_tree_summary(&self, account: &str) -> zbus::Result<FolderTreeSummary>;

    /// A folder with a page of its subfolders.
    #[zbus(no_autostart)]
    fn list_remote_folders(
        &self,
        account: &str,
        folder: &str,
        after_name: &str,
        after_id: &str,
        limit: u32,
    ) -> zbus::Result<RemoteFolderPage>;

    /// The folder at a path.
    #[zbus(no_autostart)]
    fn find_remote_folder(&self, account: &str, path: &[&str]) -> zbus::Result<FoundFolder>;

    /// A page of the items without a place in the tree.
    #[zbus(no_autostart)]
    fn list_unusable_items(
        &self,
        account: &str,
        after_id: &str,
        limit: u32,
    ) -> zbus::Result<UnusableItemPage>;

    /// The excluded folders.
    #[zbus(no_autostart)]
    fn selection(&self, account: &str) -> zbus::Result<Selection>;

    /// Replaces the list of excluded folders.
    #[zbus(no_autostart)]
    fn set_selection(&self, account: &str, excluded: &[&str]) -> zbus::Result<()>;

    /// A page of what of a folder cannot be chosen, or cannot come down as it is.
    #[zbus(no_autostart)]
    fn list_remote_others(
        &self,
        account: &str,
        folder: &str,
        after_name: &str,
        after_id: &str,
        limit: u32,
    ) -> zbus::Result<RemoteOtherPage>;

    /// What a choice of folders would do.
    #[zbus(no_autostart)]
    fn preview_selection(
        &self,
        account: &str,
        excluded: &[&str],
        include: &[&str],
        check_token: &str,
    ) -> zbus::Result<SelectionPreview>;

    /// Replaces the excluded folders after `grace` seconds.
    #[zbus(no_autostart)]
    fn apply_selection(
        &self,
        account: &str,
        excluded: &[&str],
        include: &[&str],
        grace: u32,
    ) -> zbus::Result<SelectionAnswer>;

    /// This connection's choice of folders that still waits.
    #[zbus(no_autostart)]
    fn pending_selection(&self, account: &str) -> zbus::Result<PendingSelection>;

    /// Stops the time of a change that waits.
    #[zbus(no_autostart)]
    fn hold_pending_change(&self, id: &str) -> zbus::Result<()>;

    /// Lets it go on.
    #[zbus(no_autostart)]
    fn release_pending_change(&self, id: &str) -> zbus::Result<()>;

    /// Makes a change that waits now.
    #[zbus(no_autostart)]
    fn commit_pending_change(&self, id: &str) -> zbus::Result<()>;

    /// Takes a change that waits back.
    #[zbus(no_autostart)]
    fn cancel_pending_change(&self, id: &str) -> zbus::Result<()>;

    /// The user has seen the tree's notice.
    #[zbus(no_autostart)]
    fn dismiss_tree_notice(&self, account: &str) -> zbus::Result<()>;

    /// The path proposed for the account's sync folder (DESIGN §7.4).
    #[zbus(no_autostart)]
    fn proposed_sync_root(&self, account: &str) -> zbus::Result<String>;

    /// Whether the folder at `path` (a full path, or `~/…`) can be the account's sync folder (DESIGN
    /// §7.4). Changes nothing.
    #[zbus(no_autostart)]
    fn check_sync_root(&self, account: &str, path: &str) -> zbus::Result<FolderCheck>;

    /// Makes the folder a check gave `check_token` for the account's sync folder and starts syncing
    /// (DESIGN §7.8).
    #[zbus(no_autostart)]
    fn finish_setup(
        &self,
        account: &str,
        check_token: &str,
        excluded: &[&str],
    ) -> zbus::Result<SetupAnswer>;

    /// Whether the folder at `path` is the account's sync folder, moved: then syncing goes on with it;
    /// or can be used in its place (DESIGN §5.4).
    #[zbus(no_autostart)]
    fn locate_sync_root(&self, account: &str, path: &str) -> zbus::Result<FolderCheck>;

    /// Syncs with the folder a check gave `check_token` for in place of the account's own, as a merge:
    /// nothing is deleted (DESIGN §5.4).
    #[zbus(no_autostart)]
    fn use_sync_root(&self, account: &str, check_token: &str) -> zbus::Result<SetupAnswer>;

    /// Downloads everything again into the account's folder, which is gone or was emptied (DESIGN
    /// §5.4).
    #[zbus(no_autostart)]
    fn download_again(&self, account: &str) -> zbus::Result<SetupAnswer>;

    /// Goes on with the account's folder, which lost only Asya Drive's marker and holds `files` files
    /// (DESIGN §5.6).
    #[zbus(no_autostart)]
    fn continue_with_folder(
        &self,
        account: &str,
        files: u64,
        more: bool,
    ) -> zbus::Result<SetupAnswer>;

    /// What syncing with the drive that replaced the account's means (DESIGN §5.4).
    #[zbus(no_autostart)]
    fn prepare_adopt_drive(&self, account: &str) -> zbus::Result<DriveAdoption>;

    /// Syncs the account's folder with the drive `drive_token` names, as a merge (DESIGN §5.4).
    #[zbus(no_autostart)]
    fn adopt_replaced_drive(&self, account: &str, drive_token: &str) -> zbus::Result<AdoptResult>;

    /// Syncs the folder a check gave `check_token` for with the drive that replaced the account's, as a
    /// merge (DESIGN §5.4).
    #[zbus(no_autostart)]
    fn adopt_drive_in_folder(&self, account: &str, check_token: &str) -> zbus::Result<SetupAnswer>;

    /// The user agreed that what they change in the account's folder reaches the drive, which only
    /// downloaded so far. Both sides are merged first, with nothing deleted.
    #[zbus(no_autostart)]
    fn sync_both_ways(&self, account: &str) -> zbus::Result<()>;

    /// The disk and the trash of the account's folder (DESIGN §5.3).
    #[zbus(no_autostart)]
    fn sync_root_status(&self, account: &str) -> zbus::Result<SyncRootStatus>;

    /// What syncs right now (DESIGN §5.7).
    #[zbus(no_autostart)]
    fn sync_progress(&self, account: &str) -> zbus::Result<SyncProgress>;

    /// At most `limit` of the things done, the newest first, before the entry `before` (0: from the
    /// newest) (DESIGN §5.4).
    #[zbus(no_autostart)]
    fn activity(&self, account: &str, before: u64, limit: u32) -> zbus::Result<ActivityPage>;

    /// What does not sync, counted by group (DESIGN §10.5).
    #[zbus(no_autostart)]
    fn sync_issues(&self, account: &str) -> zbus::Result<SyncIssues>;

    /// At most `limit` files of a group in a section, after the one named (empty: from the first)
    /// (DESIGN §10.5).
    #[zbus(no_autostart)]
    fn sync_issue_items(
        &self,
        account: &str,
        group: &str,
        section: &str,
        after_id: &str,
        limit: u32,
    ) -> zbus::Result<IssuePage>;

    /// At most `limit` files that changed in two places and are not marked as reviewed, the newest first,
    /// before the one named (0: from the newest) (DESIGN §10.5).
    #[zbus(no_autostart)]
    fn conflicts(&self, account: &str, before: u64, limit: u32) -> zbus::Result<ConflictPage>;

    /// Keeps one version of a conflict alone, after `grace` seconds (DESIGN §10.2).
    #[zbus(no_autostart)]
    fn keep_conflict_version(
        &self,
        account: &str,
        conflict: u64,
        generation: &str,
        keep: &str,
        grace: u32,
    ) -> zbus::Result<ConflictAnswer>;

    /// Keeps both versions of a conflict, after `grace` seconds (DESIGN §10.2).
    #[zbus(no_autostart)]
    fn review_conflict(
        &self,
        account: &str,
        conflict: u64,
        grace: u32,
    ) -> zbus::Result<ConflictAnswer>;

    /// The same for all of `conflicts` (DESIGN §10.2).
    #[zbus(no_autostart)]
    fn review_conflicts(
        &self,
        account: &str,
        conflicts: &[u64],
        grace: u32,
    ) -> zbus::Result<ConflictAnswer>;

    /// Tries a group's files again in the next sync, never sooner than Microsoft allows (DESIGN
    /// §10.5).
    #[zbus(no_autostart)]
    fn retry_sync_issues(&self, account: &str, group: &str) -> zbus::Result<()>;

    /// The user has seen the news of a group (DESIGN §10.5).
    #[zbus(no_autostart)]
    fn dismiss_sync_issues(&self, account: &str, group: &str) -> zbus::Result<()>;

    /// The user has read what is said of the files that were changed as they went to the trash, up to
    /// those since `until`, in seconds since 1970 (DESIGN §10.6).
    #[zbus(no_autostart)]
    fn dismiss_trash_notices(&self, account: &str, until: i64) -> zbus::Result<()>;

    /// The same for any group that is a notice (DESIGN §18.8).
    #[zbus(no_autostart)]
    fn dismiss_notices(&self, account: &str, group: &str, until: i64) -> zbus::Result<()>;

    /// The user's answer for documents whose links they deleted here (DESIGN §18.8).
    #[zbus(no_autostart)]
    fn answer_deleted_links(
        &self,
        account: &str,
        items: &[&str],
        answer: &str,
    ) -> zbus::Result<u32>;

    /// Takes documents out of the drive's trash (DESIGN §18.8).
    #[zbus(no_autostart)]
    fn restore_documents(&self, account: &str, items: &[&str]) -> zbus::Result<u32>;

    /// The address where a file that does not sync is seen in a browser; the drive's trash when `item` is
    /// empty (DESIGN §18.8).
    #[zbus(no_autostart)]
    fn web_page(&self, account: &str, item: &str) -> zbus::Result<String>;

    /// What waits for the user's decision, in the order to look at it, and what is answered until
    /// that is carried out ([`SafetyStop::answered`]); empty when there is nothing (DESIGN §6).
    #[zbus(no_autostart)]
    fn safety_stops(&self, account: &str) -> zbus::Result<Vec<SafetyStop>>;

    /// At most `limit` files of a safety stop after the first `offset`, sorted by `name`, `folder` or
    /// `size` (DESIGN §6).
    #[zbus(no_autostart)]
    fn safety_stop_files(
        &self,
        account: &str,
        stop: &str,
        offset: u32,
        limit: u32,
        sort: &str,
    ) -> zbus::Result<StopFilePage>;

    /// Answers a safety stop, for exactly its files (DESIGN §6).
    #[zbus(no_autostart)]
    fn resolve_safety_stop(
        &self,
        account: &str,
        stop: &str,
        choice: &str,
    ) -> zbus::Result<StopAnswer>;

    /// Stops syncing until `Resume`, over restarts too (DESIGN §5.4).
    #[zbus(no_autostart)]
    fn pause(&self, account: &str) -> zbus::Result<()>;

    /// Goes on syncing (DESIGN §5.4).
    #[zbus(no_autostart)]
    fn resume(&self, account: &str) -> zbus::Result<()>;

    /// Opens the account's folder in the file manager (DESIGN §5.8); `activation_token` may be empty.
    ///
    #[zbus(no_autostart)]
    fn open_sync_root(&self, account: &str, activation_token: &str) -> zbus::Result<ShowResult>;

    /// Shows something in the account's folder, by its path in it, in the file manager; it is never
    /// opened (DESIGN §5.8).
    #[zbus(no_autostart)]
    fn show_in_folder(
        &self,
        account: &str,
        path: &str,
        activation_token: &str,
    ) -> zbus::Result<ShowResult>;

    /// Lets the account's large files go on the metered network there is now (DESIGN §5.4).
    #[zbus(no_autostart)]
    fn sync_anyway(&self, account: &str) -> zbus::Result<()>;

    /// The settings (DESIGN §9.7).
    #[zbus(no_autostart)]
    fn settings(&self) -> zbus::Result<Settings>;

    /// Turns starting at login on or off (DESIGN §9.2).
    #[zbus(no_autostart)]
    fn set_start_at_login(&self, on: bool) -> zbus::Result<StartAtLogin>;

    /// Shows the tray icon or takes it away (DESIGN §9.2).
    #[zbus(no_autostart)]
    fn set_show_tray(&self, shown: bool) -> zbus::Result<()>;

    /// Keeps whether the window is `system`, `light` or `dark` (DESIGN §9.2).
    #[zbus(no_autostart)]
    fn set_appearance(&self, appearance: &str) -> zbus::Result<()>;

    /// Whether large files wait on a metered network (DESIGN §9.3).
    #[zbus(no_autostart)]
    fn set_pause_on_metered(&self, on: bool) -> zbus::Result<()>;

    /// The page the window was asked for, once.
    #[zbus(no_autostart)]
    fn take_requested_page(&self) -> zbus::Result<RequestedPage>;

    /// What "Save diagnostics" would save.
    #[zbus(no_autostart)]
    fn prepare_diagnostics(&self, include_names: bool) -> zbus::Result<DiagnosticsPreview>;

    /// Writes a prepared report into a file.
    #[zbus(no_autostart)]
    fn save_diagnostics(&self, id: &str, file: files::Handed<'_>) -> zbus::Result<()>;

    /// Stops the daemon (DESIGN §4.5).
    #[zbus(no_autostart)]
    fn quit(&self) -> zbus::Result<()>;

    /// Which folders become ordinary ones before the programs are removed (ARCHITECTURE §9).
    #[zbus(no_autostart)]
    fn before_removal(&self) -> zbus::Result<Removal>;

    /// Makes them ordinary folders and stops the daemon (ARCHITECTURE §9).
    #[zbus(no_autostart)]
    fn make_ready_for_removal(&self, online_only: u64) -> zbus::Result<Removal>;

    /// Asks GitHub whether there is a newer version (DESIGN §21).
    #[zbus(no_autostart)]
    fn check_new_version(&self) -> zbus::Result<NewVersion>;

    /// Ends that.
    #[zbus(no_autostart)]
    fn cancel_new_version(&self) -> zbus::Result<()>;

    /// Finishes the setup, and says how the files are to be kept (DESIGN §20.9).
    #[zbus(no_autostart)]
    fn finish_setup_as(
        &self,
        account: &str,
        check_token: &str,
        excluded: &[&str],
        files: &str,
    ) -> zbus::Result<SetupAnswer>;

    /// How an account's files are kept, and what of them is here.
    #[zbus(no_autostart)]
    fn files_here(&self, account: &str) -> zbus::Result<FilesHere>;

    /// Changes how they are kept.
    #[zbus(no_autostart)]
    fn change_files(
        &self,
        account: &str,
        files: &str,
        free_up: bool,
    ) -> zbus::Result<ChangeFilesAnswer>;

    /// Where the files can go when everything is to be kept (macOS).
    #[zbus(no_autostart)]
    fn place_for_files(&self, account: &str, folder: &str) -> zbus::Result<FolderCheck>;

    /// Keeps everything, in a folder at `path`.
    #[zbus(no_autostart)]
    fn keep_everything_in(&self, account: &str, path: &str) -> zbus::Result<ChangeFilesAnswer>;

    /// What is always kept on this computer.
    #[zbus(no_autostart)]
    fn list_always_kept(
        &self,
        account: &str,
        after: &str,
        limit: u32,
    ) -> zbus::Result<AlwaysKeptPage>;

    /// Always keeps files and folders on this computer, or no longer.
    #[zbus(no_autostart)]
    fn set_always_kept(
        &self,
        account: &str,
        paths_are: &str,
        paths: &[Vec<u8>],
        kept: bool,
        grace: u32,
        tell: &str,
    ) -> zbus::Result<FilesAnswer>;

    /// Frees the space of files that are safely on the drive.
    #[zbus(no_autostart)]
    fn free_up_space(
        &self,
        account: &str,
        paths_are: &str,
        paths: &[Vec<u8>],
        grace: u32,
        tell: &str,
    ) -> zbus::Result<FilesAnswer>;

    /// Downloads files once.
    #[zbus(no_autostart)]
    fn download_now(
        &self,
        account: &str,
        paths_are: &str,
        paths: &[Vec<u8>],
        tell: &str,
    ) -> zbus::Result<FilesAnswer>;

    /// How freeing space ended.
    #[zbus(no_autostart)]
    fn freed_up(&self, account: &str, change: &str) -> zbus::Result<FreedUp>;

    /// Stops a download that runs because its file was opened.
    #[zbus(no_autostart)]
    fn stop_fetch(&self, account: &str, fetch: u64) -> zbus::Result<()>;

    /// The files that could not be opened.
    #[zbus(no_autostart)]
    fn files_not_opened(&self, account: &str) -> zbus::Result<FilesNotOpened>;

    /// The user has read of them.
    #[zbus(no_autostart)]
    fn dismiss_files_not_opened(&self, account: &str) -> zbus::Result<()>;

    /// The libraries, in the order they were added.
    #[zbus(no_autostart)]
    fn list_libraries(&self) -> zbus::Result<Vec<LibrarySummary>>;

    /// What only a library has.
    #[zbus(no_autostart)]
    fn library_details(&self, library: &str) -> zbus::Result<LibraryDetails>;

    /// Whether an account may look for sites.
    #[zbus(no_autostart)]
    fn sites_access(&self, account: &str, again: bool) -> zbus::Result<SitesAccessAnswer>;

    /// Signs an account in once more, for one permission more.
    #[zbus(no_autostart)]
    fn begin_permission(&self, account: &str, permission: &str) -> zbus::Result<String>;

    /// The sites that match some words, or without any those the user follows.
    #[zbus(no_autostart)]
    fn find_sites(&self, account: &str, words: &str, next: &str) -> zbus::Result<SitePage>;

    /// The libraries of a site.
    #[zbus(no_autostart)]
    fn site_libraries(
        &self,
        account: &str,
        site: &str,
        next: &str,
    ) -> zbus::Result<SiteLibraryPage>;

    /// Where a pasted address leads.
    #[zbus(no_autostart)]
    fn look_at_address(&self, account: &str, address: &str) -> zbus::Result<AddressAnswer>;

    /// The shortcuts in an account's own drive that lead into a library.
    #[zbus(no_autostart)]
    fn library_shortcuts(&self, account: &str) -> zbus::Result<LibraryShortcuts>;

    /// Adds a library below an account.
    #[zbus(no_autostart)]
    fn add_library(
        &self,
        account: &str,
        drive: &str,
        folder: &str,
        folder_name: &str,
    ) -> zbus::Result<AddLibraryAnswer>;

    /// Ends syncing a library.
    #[zbus(no_autostart)]
    fn stop_library(&self, library: &str) -> zbus::Result<()>;

    /// Ends a library whose setup is not finished.
    #[zbus(no_autostart)]
    fn cancel_library(&self, library: &str) -> zbus::Result<bool>;

    /// Tries again whether a library takes changes.
    #[zbus(no_autostart)]
    fn try_writing_again(&self, library: &str) -> zbus::Result<()>;

    /// The user has read that the library takes no changes (DESIGN §22.8).
    fn dismiss_read_only(&self, library: &str) -> zbus::Result<()>;

    /// What is on this computer changed, or what is always kept.
    #[zbus(signal)]
    fn files_here_changed(&self, account: String) -> zbus::Result<()>;

    /// The settings changed.
    #[zbus(signal)]
    fn settings_changed(&self) -> zbus::Result<()>;

    /// The window is asked for a page.
    #[zbus(signal)]
    fn page_requested(&self) -> zbus::Result<()>;

    /// The user quit Asya Drive.
    #[zbus(signal)]
    fn quitting(&self) -> zbus::Result<()>;

    /// The list of accounts changed.
    #[zbus(signal)]
    fn accounts_changed(&self) -> zbus::Result<()>;

    /// An account's status, storage or details changed.
    #[zbus(signal)]
    fn account_changed(&self, account: String) -> zbus::Result<()>;

    /// An account's folder tree, its status or its excluded folders changed.
    #[zbus(signal)]
    fn folder_tree_changed(&self, account: String) -> zbus::Result<()>;

    /// What syncs right now changed.
    #[zbus(signal)]
    fn sync_progress_changed(&self, account: String) -> zbus::Result<()>;

    /// Something was done.
    #[zbus(signal)]
    fn activity_changed(&self, account: String) -> zbus::Result<()>;

    /// The files that do not sync changed.
    #[zbus(signal)]
    fn sync_issues_changed(&self, account: String) -> zbus::Result<()>;

    /// The files that changed in two places changed.
    #[zbus(signal)]
    fn conflicts_changed(&self, account: String) -> zbus::Result<()>;

    /// A step of a sign-in this connection started.
    #[zbus(signal)]
    fn sign_in_progress(&self, id: String, step: String, data: StepData) -> zbus::Result<()>;

    /// A step of a sign-out this connection started.
    #[zbus(signal)]
    fn sign_out_progress(&self, id: String, step: String, data: SignOutData) -> zbus::Result<()>;

    /// A change this connection made, and that waited, ended.
    #[zbus(signal)]
    fn pending_change_finished(&self, id: String, outcome: ChangeOutcome) -> zbus::Result<()>;
}

/// Whether [`connect`] may make the bus start the daemon through D-Bus activation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Activation {
    /// The bus starts the daemon if it is not running ([`start_daemon`]): the window and the CLI
    /// when the user asks for something.
    #[default]
    Allow,
    /// Nothing is started: when no daemon runs, [`connect`] fails with [`Error::NotRunning`].
    Never,
}

/// What [`start_daemon`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Started {
    /// The bus started the daemon, which now owns its name.
    Started,
    /// A program already owned the daemon's name; nothing was started. Whether it is our
    /// daemon is for [`OwnerCheck::check`] to say.
    AlreadyRunning,
}

/// A client of the daemon, pinned to an owner that passed an [`OwnerCheck`]: every call goes to
/// that owner's unique name, never to the well-known name, so a program that takes the name
/// later receives nothing. Calls to a unique name never start anything.
#[derive(Debug, Clone)]
pub struct DaemonClient {
    /// `org.freedesktop.DBus.Properties` on the daemon's object, without a cache, so every
    /// read is a call.
    properties: Proxy<'static>,
    /// [`INTERFACE`] on the daemon's object, for its methods.
    methods: Proxy<'static>,
    owner: CheckedOwner,
}

impl DaemonClient {
    /// A client for `owner`, which must have been checked on `route`. Makes no call yet.
    ///
    /// # Errors
    ///
    /// [`Error::NotOurs`] with [`OwnerError::OtherBus`] when `owner` was checked on another
    /// bus; [`Error::Proxy`] when the proxy cannot be created on the connection.
    pub async fn new(route: &Route, owner: CheckedOwner) -> Result<Self, Error> {
        if !owner.is_on(route) {
            return Err(Error::NotOurs(OwnerError::OtherBus));
        }
        let connection = &owner.connection(route).clone();
        let properties = zbus::proxy::Builder::<Proxy<'static>>::new(connection)
            .destination(owner.unique_name().to_owned())
            .path(OBJECT_PATH)
            .interface(PROPERTIES_INTERFACE)
            .cache_properties(CacheProperties::No)
            .build()
            .await
            .map_err(Error::Proxy)?;
        let methods = zbus::proxy::Builder::<Proxy<'static>>::new(connection)
            .destination(owner.unique_name().to_owned())
            .path(OBJECT_PATH)
            .interface(INTERFACE)
            .cache_properties(CacheProperties::No)
            .build()
            .await
            .map_err(Error::Proxy)?;
        Ok(Self {
            properties,
            methods,
            owner,
        })
    }

    /// The connection the client calls through.
    #[must_use]
    pub fn connection(&self) -> &Connection {
        self.properties.connection()
    }

    /// The checked owner every call goes to.
    #[must_use]
    pub fn owner(&self) -> &CheckedOwner {
        &self.owner
    }

    /// Listens from now on; what is returned completes when this client's daemon is no longer there.
    ///
    /// # Errors
    ///
    /// [`Error::Watch`] when the system does not let us listen.
    #[cfg(target_os = "linux")]
    pub async fn watch_end(&self) -> Result<impl Future<Output = ()> + use<>, Error> {
        use std::future::poll_fn;

        let mut owners = crate::watch_owner(self.connection()).await?;
        let ours = self.owner.unique_name().to_owned();
        Ok(async move {
            while let Some(Some(owner)) =
                poll_fn(|context| Pin::new(&mut owners).poll_next(context)).await
            {
                if owner != ours {
                    break;
                }
            }
        })
    }

    /// Listens from now on; what is returned completes when this client's daemon is no longer there.
    ///
    /// # Errors
    ///
    /// None here; on Linux the bus may fail.
    #[cfg(not(target_os = "linux"))]
    #[allow(
        clippy::unused_async,
        clippy::unused_async_trait_impl,
        reason = "Linux' asks the bus"
    )]
    pub async fn watch_end(&self) -> Result<impl Future<Output = ()> + use<>, Error> {
        let connection = self.connection().clone();
        Ok(async move { connection.closed().await })
    }

    /// A [`DaemonProxy`] addressed to the checked owner, with zbus's property cache and change
    /// streams.
    ///
    /// # Errors
    ///
    /// [`Error::Proxy`] when the proxy cannot be created.
    pub async fn proxy(&self) -> Result<DaemonProxy<'static>, Error> {
        DaemonProxy::new(self.connection(), self.owner.unique_name().to_owned())
            .await
            .map_err(Error::Proxy)
    }

    /// Every signal of the daemon's interface, from the checked owner alone. What comes after this
    /// returned is not missed.
    ///
    /// # Errors
    ///
    /// [`Error::Watch`] when they cannot be subscribed to.
    pub async fn signals(&self) -> Result<Signals, Error> {
        let connection = self.connection();
        let mut rule = MatchRule::builder()
            .msg_type(message::Type::Signal)
            .path(OBJECT_PATH)
            .interface(INTERFACE);
        // Without a bus nobody but the daemon is at the other end, and nobody says who sends.
        if connection.is_bus() {
            rule = rule.sender(self.owner.unique_name());
        }
        let rule = rule.build().map_err(Error::Watch)?;
        MessageStream::for_match_rule(rule, connection, None)
            .await
            .map(Signals)
            .map_err(Error::Watch)
    }

    /// The daemon's version, as in its `Cargo.toml`.
    ///
    /// # Errors
    ///
    /// - [`Error::NotRunning`] when the checked owner is gone.
    /// - [`Error::Refused`] when the bus refused or failed the call itself.
    /// - [`Error::Call`] when the daemon answered with an error or the call failed on our side.
    pub async fn version(&self) -> Result<String, Error> {
        self.property("Version").await
    }

    /// The providers accounts can be added for, `(id, name)`.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::version`].
    pub async fn providers(&self) -> Result<Vec<(String, String)>, Error> {
        self.property("Providers").await
    }

    /// The redirect address a user's own client id registers (`http://localhost`).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::version`].
    pub async fn redirect_uri(&self) -> Result<String, Error> {
        self.property("RedirectUri").await
    }

    /// The package the daemon came in (DESIGN §21.4). It says how Asya Drive is updated.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::version`]; a daemon older than this property answers [`Error::Call`].
    pub async fn install_kind(&self) -> Result<InstallKind, Error> {
        let name: String = self.property("InstallKind").await?;
        Ok(InstallKind::from_name(&name))
    }

    /// The day the daemon's version was released, in seconds since 1970; `None` for one that was not.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::install_kind`].
    pub async fn released_at(&self) -> Result<Option<i64>, Error> {
        let at: i64 = self.property("ReleasedAt").await?;
        Ok((at > 0).then_some(at))
    }

    /// The accounts, in the order added.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::version`]; [`Error::NotAllowed`] when the daemon does not admit us.
    /// [`Error::daemon_error`] reads the daemon's own error out of [`Error::Call`].
    pub async fn list_accounts(&self) -> Result<Vec<AccountSummary>, Error> {
        self.call("ListAccounts", &()).await
    }

    /// An account's status.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::list_accounts`]; `UnknownAccount` for an id the daemon does not know.
    pub async fn account_status(&self, account: &str) -> Result<AccountStatus, Error> {
        self.call("AccountStatus", &(account,)).await
    }

    /// An account's storage.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_status`].
    pub async fn account_storage(&self, account: &str) -> Result<AccountStorage, Error> {
        self.call("AccountStorage", &(account,)).await
    }

    /// An account's details.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_status`].
    pub async fn account_details(&self, account: &str) -> Result<AccountDetails, Error> {
        self.call("AccountDetails", &(account,)).await
    }

    /// What stands behind an account's error state, for **Show details** (own).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_status`], and [`Error::NotAllowed`] when the daemon does not
    /// take this program for ours.
    pub async fn account_problem(&self, account: &str) -> Result<AccountProblem, Error> {
        self.call("AccountProblem", &(account,)).await
    }

    /// Checks an account's sign-in and storage now.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_status`].
    pub async fn check_now(&self, account: &str) -> Result<(), Error> {
        self.call("CheckNow", &(account,)).await
    }

    /// What the password store can do now.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::list_accounts`].
    pub async fn check_secret_store(&self) -> Result<SecretStoreState, Error> {
        self.call("CheckSecretStore", &()).await
    }

    /// Asks the password store to unlock its keyring, or to create one.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::list_accounts`].
    pub async fn unlock_keyring(&self) -> Result<(), Error> {
        self.call("UnlockKeyring", &()).await
    }

    /// Starts adding an account with `provider` and `client_id` (`None`: the built-in one);
    /// returns the sign-in's id. Subscribe to `SignInProgress` first.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::list_accounts`]; `InvalidArgument` for an unknown provider or a
    /// malformed client id, `Busy` when too many sign-ins run.
    pub async fn begin_sign_in(
        &self,
        provider: &str,
        client_id: Option<&str>,
    ) -> Result<String, Error> {
        self.call("BeginSignIn", &(provider, client_id.unwrap_or_default()))
            .await
    }

    /// Starts adding an account with a device code: [`SignInStep::DeviceCode`](crate::types::SignInStep)
    /// then says what the user enters where. Returns the sign-in's id. Subscribe to `SignInProgress` first.
    ///
    /// Only for the command line, when its user asked for it (ARCHITECTURE §5).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::begin_sign_in`]; `InvalidArgument` for a provider without such codes too.
    pub async fn begin_device_sign_in(
        &self,
        provider: &str,
        client_id: Option<&str>,
    ) -> Result<String, Error> {
        let arguments = (provider, client_id.unwrap_or_default());
        self.call("BeginDeviceSignIn", &arguments).await
    }

    /// Starts signing `account` in again with a device code, as [`DaemonClient::begin_device_sign_in`];
    /// `client_id` is `None` for the one it has.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::begin_device_sign_in`]; `UnknownAccount`, and `Busy` while the account signs in
    /// or out.
    pub async fn reauthenticate_with_device_code(
        &self,
        account: &str,
        client_id: Option<&str>,
    ) -> Result<String, Error> {
        let arguments = (account, client_id.unwrap_or_default());
        self.call("ReauthenticateWithDeviceCode", &arguments).await
    }

    /// Stops a sign-in this connection started.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::list_accounts`]; `UnknownSignIn` for an id that is not ours.
    pub async fn cancel_sign_in(&self, id: &str) -> Result<(), Error> {
        self.call("CancelSignIn", &(id,)).await
    }

    /// The address of a sign-in this connection started, for **Copy sign-in address**.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::cancel_sign_in`].
    pub async fn sign_in_address(&self, id: &str) -> Result<String, Error> {
        self.call("SignInAddress", &(id,)).await
    }

    /// Goes on with a sign-in this connection started from `address`, where the browser of another
    /// device ended.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::cancel_sign_in`].
    pub async fn submit_sign_in_address(
        &self,
        id: &str,
        address: &str,
    ) -> Result<PastedAddress, Error> {
        self.call("SubmitSignInAddress", &(id, address)).await
    }

    /// Reads the file of a client made at Google. The daemon keeps the client for this connection
    /// until it is used or dropped.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::list_accounts`]; what is wrong with the file is in the answer.
    pub async fn read_client_file(&self, file: BorrowedFile<'_>) -> Result<ClientDraft, Error> {
        self.call("ReadClientFile", &(files::send(file),)).await
    }

    /// Checks a client of Google's as it was typed. The daemon reads the secret from `secret` to its
    /// end: a pipe or a file in memory, never a file on the disk. An empty one checks the ID alone.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::list_accounts`]; what is wrong with either is in the answer.
    pub async fn check_client(
        &self,
        client_id: &str,
        secret: BorrowedFile<'_>,
    ) -> Result<ClientCheck, Error> {
        self.call("CheckClient", &(client_id, files::send(secret)))
            .await
    }

    /// Keeps the client `account` signs in with, to add another account with it.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_status`]; `Failed` when the password store does not give it.
    pub async fn use_client_of(&self, account: &str) -> Result<ClientDraft, Error> {
        self.call("UseClientOf", &(account,)).await
    }

    /// Forgets a client the daemon keeps for this connection.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::list_accounts`].
    pub async fn drop_client(&self, draft: &str) -> Result<(), Error> {
        self.call("DropClient", &(draft,)).await
    }

    /// Starts adding an account of `provider` with the client kept under `draft`; returns the
    /// sign-in's id. The draft goes once the sign-in succeeded, and stays after a failure. Subscribe to `SignInProgress` first.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::begin_sign_in`]; `UnknownClient` for a draft that is not ours.
    pub async fn begin_sign_in_with_client(
        &self,
        provider: &str,
        draft: &str,
    ) -> Result<String, Error> {
        self.call("BeginSignInWithClient", &(provider, draft)).await
    }

    /// Gives `account` the client kept under `draft`; returns the sign-in's id. When only the secret
    /// is another, the attempt ends with [`SignInStep::Saved`](crate::types::SignInStep::Saved).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::reauthenticate_account`]; `UnknownClient` for a draft that is not ours.
    pub async fn set_client(&self, account: &str, draft: &str) -> Result<String, Error> {
        self.call("SetClient", &(account, draft)).await
    }

    /// The address of a page of Google's, with the project of `account` or `draft` where the page takes
    /// one.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_status`]; `UnknownClient` for a draft that is not ours.
    pub async fn google_page(
        &self,
        account: Option<&str>,
        draft: Option<&str>,
        page: GooglePage,
    ) -> Result<String, Error> {
        self.call(
            "GooglePage",
            &(account.unwrap_or_default(), draft.unwrap_or_default(), page),
        )
        .await
    }

    /// Starts signing `account` in again; returns the sign-in's id.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_status`]; `Busy` while it signs in or out.
    pub async fn reauthenticate_account(&self, account: &str) -> Result<String, Error> {
        self.call("ReauthenticateAccount", &(account,)).await
    }

    /// Starts signing `account` in with `client_id` (`None`: the built-in one); returns the
    /// sign-in's id.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::reauthenticate_account`]; `InvalidArgument` for a malformed client id.
    pub async fn set_client_id(
        &self,
        account: &str,
        client_id: Option<&str>,
    ) -> Result<String, Error> {
        self.call("SetClientId", &(account, client_id.unwrap_or_default()))
            .await
    }

    /// Renames `account`.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_status`].
    pub async fn rename_account(&self, account: &str, name: &str) -> Result<RenameResult, Error> {
        self.call("RenameAccount", &(account, name)).await
    }

    /// Starts signing `account` out; returns the sign-out's id. Subscribe to `SignOutProgress`
    /// first.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::reauthenticate_account`].
    pub async fn sign_out(
        &self,
        account: &str,
        when_store_unreachable: WhenStoreUnreachable,
    ) -> Result<String, Error> {
        let when = match when_store_unreachable {
            WhenStoreUnreachable::Refuse => "refuse",
            WhenStoreUnreachable::Defer => "defer",
        };
        self.call("SignOut", &(account, when)).await
    }

    /// Stops a sign-out this connection started.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::list_accounts`]; `UnknownSignOut` for an id that is not ours.
    pub async fn cancel_sign_out(&self, id: &str) -> Result<(), Error> {
        self.call("CancelSignOut", &(id,)).await
    }

    /// Tells the daemon what the window shows: `account` (`None` for none), `page`, focus.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_status`].
    pub async fn report_view(
        &self,
        account: Option<&str>,
        page: Page,
        focused: bool,
    ) -> Result<(), Error> {
        self.call("ReportView", &(account.unwrap_or_default(), page, focused))
            .await
    }

    /// How far `account`'s folder tree can be trusted.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_status`].
    pub async fn folder_tree_status(&self, account: &str) -> Result<FolderTreeStatus, Error> {
        self.call("FolderTreeStatus", &(account,)).await
    }

    /// The size of `account`'s folder tree and what of it is kept (own).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_problem`].
    pub async fn folder_tree_summary(&self, account: &str) -> Result<FolderTreeSummary, Error> {
        self.call("FolderTreeSummary", &(account,)).await
    }

    /// `folder` (`None`: the top level) with at most `limit` of its subfolders (1 to
    /// [`crate::types::PAGE_MAX`]) after the one with this name and id (`None`: from the first)
    /// (own).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_problem`]; `UnknownFolder` when the tree has no such folder,
    /// `TreeNotReady` when nothing of it was read yet.
    pub async fn list_remote_folders(
        &self,
        account: &str,
        folder: Option<&str>,
        after: Option<(&str, &str)>,
        limit: u32,
    ) -> Result<RemoteFolderPage, Error> {
        let (name, id) = after.unwrap_or_default();
        let body = (account, folder.unwrap_or_default(), name, id, limit);
        self.call("ListRemoteFolders", &body).await
    }

    /// The folder at `path`, one name per level, as a person types it (own).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::list_remote_folders`].
    pub async fn find_remote_folder(
        &self,
        account: &str,
        path: &[&str],
    ) -> Result<FoundFolder, Error> {
        self.call("FindRemoteFolder", &(account, path)).await
    }

    /// At most `limit` of the items without a place in the tree, after the one with this id
    /// (`None`: from the first) (own).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_problem`].
    pub async fn list_unusable_items(
        &self,
        account: &str,
        after: Option<&str>,
        limit: u32,
    ) -> Result<UnusableItemPage, Error> {
        let body = (account, after.unwrap_or_default(), limit);
        self.call("ListUnusableItems", &body).await
    }

    /// The folders excluded from `account` (own).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_problem`].
    pub async fn selection(&self, account: &str) -> Result<Selection, Error> {
        self.call("Selection", &(account,)).await
    }

    /// Replaces the list of folders excluded from `account` (own).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_problem`]; `UnknownFolder` when one of them is not a folder of
    /// the tree (nothing is changed then), `InvalidArgument` for more than
    /// [`crate::types::EXCLUDED_MAX`].
    pub async fn set_selection(&self, account: &str, excluded: &[&str]) -> Result<(), Error> {
        self.call("SetSelection", &(account, excluded)).await
    }

    /// At most `limit` of the items of `folder` (`None`: the top level) that cannot be chosen or cannot
    /// come down as they are, after the one with this name and id (`None`: from the first) (own).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::list_remote_folders`].
    pub async fn list_remote_others(
        &self,
        account: &str,
        folder: Option<&str>,
        after: Option<(&str, &str)>,
        limit: u32,
    ) -> Result<RemoteOtherPage, Error> {
        let (name, id) = after.unwrap_or_default();
        let body = (account, folder.unwrap_or_default(), name, id, limit);
        self.call("ListRemoteOthers", &body).await
    }

    /// What it would do to leave out `excluded`, but nothing at or below the folders `include`;
    /// `check_token` is that of the folder that was checked for an account without one (own). A newer one of
    /// this connection for the account ends it.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::list_remote_folders`]; `UnknownFolder` when one of them is not a folder of the
    /// tree, `UnknownCheck` for the token, `Failed` when a newer one took its place.
    pub async fn preview_selection(
        &self,
        account: &str,
        excluded: &[&str],
        include: &[&str],
        check_token: Option<&str>,
    ) -> Result<SelectionPreview, Error> {
        let body = (account, excluded, include, check_token.unwrap_or_default());
        self.call("PreviewSelection", &body).await
    }

    /// Leaves out `excluded`, but nothing at or below the folders `include`, once `grace` seconds are
    /// over: at most [`crate::types::UNDO_HOLD_LIMIT`], 0 for at once (own). What waits is dropped with
    /// this connection.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::preview_selection`]; nothing is changed then.
    pub async fn apply_selection(
        &self,
        account: &str,
        excluded: &[&str],
        include: &[&str],
        grace: u32,
    ) -> Result<SelectionAnswer, Error> {
        let body = (account, excluded, include, grace);
        self.call("ApplySelection", &body).await
    }

    /// The choice of folders of this connection that still waits (own).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_problem`].
    pub async fn pending_selection(&self, account: &str) -> Result<PendingSelection, Error> {
        self.call("PendingSelection", &(account,)).await
    }

    /// Says `step` of the change `id`, which this connection made and which still waits (own). A
    /// [`ChangeStep::Commit`] is answered once the change is made.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::list_accounts`]; `UnknownChange` when it does not wait any more; for a commit
    /// also what the change failed with.
    pub async fn pending_change(&self, id: &str, step: ChangeStep) -> Result<(), Error> {
        let member = match step {
            ChangeStep::Hold => "HoldPendingChange",
            ChangeStep::Release => "ReleasePendingChange",
            ChangeStep::Commit => "CommitPendingChange",
            ChangeStep::Cancel => "CancelPendingChange",
        };
        self.call(member, &(id,)).await
    }

    /// Tells the daemon the user has seen the notice of [`FolderTreeStatus`] (own).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_problem`].
    pub async fn dismiss_tree_notice(&self, account: &str) -> Result<(), Error> {
        self.call("DismissTreeNotice", &(account,)).await
    }

    /// The path proposed for the account's sync folder (DESIGN §7.4) (own).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_problem`].
    pub async fn proposed_sync_root(&self, account: &str) -> Result<String, Error> {
        self.call("ProposedSyncRoot", &(account,)).await
    }

    /// Whether the folder at `path` (a full path, or `~/…`) can be the account's sync folder (DESIGN
    /// §7.4). Changes nothing (own).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_problem`].
    pub async fn check_sync_root(&self, account: &str, path: &str) -> Result<FolderCheck, Error> {
        self.call("CheckSyncRoot", &(account, path)).await
    }

    /// Makes the folder a check gave `check_token` for the account's sync folder and starts syncing
    /// (DESIGN §7.8) (own).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_problem`]; `HasSyncRoot`, `UnknownCheck`; `InvalidArgument` for
    /// an excluded folder's id that is none.
    pub async fn finish_setup(
        &self,
        account: &str,
        check_token: &str,
        excluded: &[&str],
    ) -> Result<SetupAnswer, Error> {
        self.call("FinishSetup", &(account, check_token, excluded))
            .await
    }

    /// Whether the folder at `path` is the account's sync folder, moved: then syncing goes on with it;
    /// or can be used in its place (DESIGN §5.4) (own).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_problem`]; `NoSyncRoot`.
    pub async fn locate_sync_root(&self, account: &str, path: &str) -> Result<FolderCheck, Error> {
        self.call("LocateSyncRoot", &(account, path)).await
    }

    /// Syncs with the folder a check gave `check_token` for in place of the account's own, as a merge:
    /// nothing is deleted (DESIGN §5.4) (own).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_problem`]; `NoSyncRoot`, `UnknownCheck`.
    pub async fn use_sync_root(
        &self,
        account: &str,
        check_token: &str,
    ) -> Result<SetupAnswer, Error> {
        self.call("UseSyncRoot", &(account, check_token)).await
    }

    /// Downloads everything again into the account's folder, which is gone or was emptied (DESIGN
    /// §5.4) (own).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_problem`]; `NoSyncRoot`.
    pub async fn download_again(&self, account: &str) -> Result<SetupAnswer, Error> {
        self.call("DownloadAgain", &(account,)).await
    }

    /// Goes on with the account's folder, which lost only Asya Drive's marker (DESIGN §5.6) (own). `files`
    /// is what the user was told it holds, from [`DaemonClient::locate_sync_root`]: when it is another
    /// number by now, nothing is done, and the answer is `Changed` with the check as it is now. The number
    /// is no proof that they are the same files. `more` is that check's too, and only for a user who was told
    /// that there are more files than were counted, and agreed.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_problem`]; `NoSyncRoot`.
    pub async fn continue_with_folder(
        &self,
        account: &str,
        files: u64,
        more: bool,
    ) -> Result<SetupAnswer, Error> {
        self.call("ContinueWithFolder", &(account, files, more))
            .await
    }

    /// What syncing with the drive that replaced the account's means (DESIGN §5.4) (own).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_problem`]; `NotReplaced`.
    pub async fn prepare_adopt_drive(&self, account: &str) -> Result<DriveAdoption, Error> {
        self.call("PrepareAdoptDrive", &(account,)).await
    }

    /// Syncs the account's folder with the drive `drive_token` names, as a merge (DESIGN §5.4) (own).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_problem`]; `NotReplaced`, `UnknownCheck`.
    pub async fn adopt_replaced_drive(
        &self,
        account: &str,
        drive_token: &str,
    ) -> Result<AdoptResult, Error> {
        self.call("AdoptReplacedDrive", &(account, drive_token))
            .await
    }

    /// Syncs the folder a check gave `check_token` for with the drive that replaced the account's, as a
    /// merge: for when the account's own folder is not where it was (DESIGN §5.4) (own). `Changed` with a
    /// new check when the folder, or the drive, is another one by then.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_problem`]; `NotReplaced`, `UnknownCheck`.
    pub async fn adopt_drive_in_folder(
        &self,
        account: &str,
        check_token: &str,
    ) -> Result<SetupAnswer, Error> {
        self.call("AdoptDriveInFolder", &(account, check_token))
            .await
    }

    /// The user agreed that what they change in the account's folder reaches the drive, which only
    /// downloaded so far ([`SyncRootStatus::two_way`]). Both sides are merged first, with nothing deleted;
    /// for an account that syncs both ways it does nothing (own).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_problem`]; `NoSyncRoot`; `Busy` while the account's files are in the
    /// middle of something long, and `Failed` when it cannot be kept: nothing changed then.
    pub async fn sync_both_ways(&self, account: &str) -> Result<(), Error> {
        self.call("SyncBothWays", &(account,)).await
    }

    /// The disk and the trash of the account's folder (DESIGN §5.3).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_status`]; `NoSyncRoot`.
    pub async fn sync_root_status(&self, account: &str) -> Result<SyncRootStatus, Error> {
        self.call("SyncRootStatus", &(account,)).await
    }

    /// What syncs right now (DESIGN §5.7).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_status`]; `NoSyncRoot`.
    pub async fn sync_progress(&self, account: &str) -> Result<SyncProgress, Error> {
        self.call("SyncProgress", &(account,)).await
    }

    /// At most `limit` of the things done, the newest first, before the entry `before` (0: from the
    /// newest) (DESIGN §5.4).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_status`]; `NoSyncRoot`.
    pub async fn activity(
        &self,
        account: &str,
        before: Option<u64>,
        limit: u32,
    ) -> Result<ActivityPage, Error> {
        self.call("Activity", &(account, before.unwrap_or_default(), limit))
            .await
    }

    /// What does not sync, counted by group (DESIGN §10.5). Without [`SyncIssues::known`] an empty list
    /// does not say that every file syncs.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_status`]; `NoSyncRoot`.
    pub async fn sync_issues(&self, account: &str) -> Result<SyncIssues, Error> {
        self.call("SyncIssues", &(account,)).await
    }

    /// At most `limit` files of a group in a section, after the one named (empty: from the first)
    /// (DESIGN §10.5) (own).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_problem`]; `NoSyncRoot`.
    pub async fn sync_issue_items(
        &self,
        account: &str,
        group: IssueGroup,
        section: IssueSection,
        after_id: Option<&str>,
        limit: u32,
    ) -> Result<IssuePage, Error> {
        self.call(
            "SyncIssueItems",
            &(account, group, section, after_id.unwrap_or_default(), limit),
        )
        .await
    }

    /// At most `limit` files that changed in two places and are not marked as reviewed, the newest first,
    /// before the one with the id `before` (DESIGN §10.5) (own). Go on with [`ConflictPage::next`] until
    /// there is none: a page can be short.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_problem`]; `NoSyncRoot`; `Failed` while the sync folder cannot be used or
    /// its setup is not finished; `Busy` when its disk does not answer.
    pub async fn conflicts(
        &self,
        account: &str,
        before: Option<u64>,
        limit: u32,
    ) -> Result<ConflictPage, Error> {
        self.call("Conflicts", &(account, before.unwrap_or_default(), limit))
            .await
    }

    /// Keeps only `keep` of a conflict that was shown with this `generation`, once `grace` seconds are over:
    /// at most [`crate::types::UNDO_HOLD_LIMIT`], 0 for at once (DESIGN §10.2) (own). What waits is dropped
    /// with this connection.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_problem`]; `NoSyncRoot`; `Busy` when the folder's disk does not answer.
    pub async fn keep_conflict_version(
        &self,
        account: &str,
        (conflict, generation): (u64, &str),
        keep: KeptVersion,
        grace: u32,
    ) -> Result<ConflictAnswer, Error> {
        let body = (account, conflict, generation, keep, grace);
        self.call("KeepConflictVersion", &body).await
    }

    /// Keeps both versions of a conflict, in the same way (own). No file is touched.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_problem`]; `NoSyncRoot`.
    pub async fn review_conflict(
        &self,
        account: &str,
        conflict: u64,
        grace: u32,
    ) -> Result<ConflictAnswer, Error> {
        self.call("ReviewConflict", &(account, conflict, grace))
            .await
    }

    /// The same for all of `conflicts`, at least one and at most [`crate::types::CONFLICTS_MAX`]: those
    /// that were shown, so that none is marked unseen (own). One that is gone is passed over.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::review_conflict`].
    pub async fn review_conflicts(
        &self,
        account: &str,
        conflicts: &[u64],
        grace: u32,
    ) -> Result<ConflictAnswer, Error> {
        self.call("ReviewConflicts", &(account, conflicts, grace))
            .await
    }

    /// Tries a group's files again in the next sync, never sooner than Microsoft allows (DESIGN
    /// §10.5).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_status`]; `NoSyncRoot`; `NotSyncing` while nothing syncs the account, as
    /// when it is paused: nothing is tried then.
    pub async fn retry_sync_issues(&self, account: &str, group: IssueGroup) -> Result<(), Error> {
        self.call("RetrySyncIssues", &(account, group)).await
    }

    /// The user has seen the news of a group (DESIGN §10.5) (own).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_problem`]; `NoSyncRoot`.
    pub async fn dismiss_sync_issues(&self, account: &str, group: IssueGroup) -> Result<(), Error> {
        self.call("DismissSyncIssues", &(account, group)).await
    }

    /// The user has read what is said of the files that were changed as they went to the trash
    /// ([`IssueGroup::ChangedInTrash`]): those since `until` or before are told no more. `until` is the
    /// newest time that was shown, so that one that came later is not dismissed unread (DESIGN §10.6)
    /// (own).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_problem`]; `NoSyncRoot`; `InvalidArgument` for a time before 1970.
    pub async fn dismiss_trash_notices(&self, account: &str, until: i64) -> Result<(), Error> {
        self.call("DismissTrashNotices", &(account, until)).await
    }

    /// The same for `group`, any that is a notice ([`IssueGroup::is_notice`]) (DESIGN §18.8) (own).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_problem`]; `NoSyncRoot`; `InvalidArgument` for another group and for a
    /// time before 1970.
    pub async fn dismiss_notices(
        &self,
        account: &str,
        group: IssueGroup,
        until: i64,
    ) -> Result<(), Error> {
        self.call("DismissNotices", &(account, group, until)).await
    }

    /// The user's `answer` for the documents `items` ([`IssueItem::item`](crate::types::IssueItem::item)),
    /// whose links they deleted here: for how many of them it is taken. Those are the ones that
    /// [`IssueGroup::LinkDeleted`] has at this moment, never one that came later (DESIGN §18.8) (own). 0 says
    /// that none of them waits for an answer.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_problem`]; `NoSyncRoot`; `NotSyncing` when nobody could take the answer, as
    /// while the account is paused or signed out: the documents may still wait; `InvalidArgument` for no document, for more than
    /// [`DOCUMENTS_MAX`](crate::types::DOCUMENTS_MAX), and for an id that is none.
    pub async fn answer_deleted_links(
        &self,
        account: &str,
        items: &[&str],
        answer: LinkAnswer,
    ) -> Result<u32, Error> {
        self.call("AnswerDeletedLinks", &(account, items, answer))
            .await
    }

    /// Takes the documents `items` out of the drive's trash: for how many of them that is tried. Those are
    /// the ones that [`IssueGroup::LinkInTrash`] has at this moment; one that the drive does not give back
    /// stays there (DESIGN §18.8) (own).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::answer_deleted_links`]; `OnlyDownloads` for an account that changes nothing on its
    /// drive.
    pub async fn restore_documents(&self, account: &str, items: &[&str]) -> Result<u32, Error> {
        self.call("RestoreDocuments", &(account, items)).await
    }

    /// The address where `item`, one of the files that do not sync, is seen in a browser, or its folder
    /// where its name is the matter; the drive's trash for `None` (DESIGN §18.8) (own).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_problem`]; `NoSyncRoot`; `InvalidArgument` for an item that is not among
    /// those files, and for an account that is not Google's.
    pub async fn web_page(&self, account: &str, item: Option<&str>) -> Result<String, Error> {
        self.call("WebPage", &(account, item.unwrap_or_default()))
            .await
    }

    /// What waits for the user's decision, in the order to look at it, and what is answered until
    /// that is carried out ([`SafetyStop::answered`]); empty when there is nothing (DESIGN §6).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_status`]; `NoSyncRoot`.
    pub async fn safety_stops(&self, account: &str) -> Result<Vec<SafetyStop>, Error> {
        self.call("SafetyStops", &(account,)).await
    }

    /// At most `limit` files of a safety stop after the first `offset`, sorted by `name`, `folder` or
    /// `size` (DESIGN §6) (own).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_problem`]; `NoSyncRoot`; `UnknownStop` when it is not there any more.
    pub async fn safety_stop_files(
        &self,
        account: &str,
        stop: &str,
        offset: u32,
        limit: u32,
        sort: StopSort,
    ) -> Result<StopFilePage, Error> {
        self.call("SafetyStopFiles", &(account, stop, offset, limit, sort))
            .await
    }

    /// Answers a safety stop, for exactly its files (DESIGN §6) (own).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_problem`]; `NoSyncRoot`.
    pub async fn resolve_safety_stop(
        &self,
        account: &str,
        stop: &str,
        choice: StopChoice,
    ) -> Result<StopAnswer, Error> {
        self.call("ResolveSafetyStop", &(account, stop, choice))
            .await
    }

    /// Stops syncing until `Resume`, over restarts too (DESIGN §5.4).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_status`]; `NoSyncRoot`.
    pub async fn pause(&self, account: &str) -> Result<(), Error> {
        self.call("Pause", &(account,)).await
    }

    /// Goes on syncing (DESIGN §5.4).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_status`]; `NoSyncRoot`.
    pub async fn resume(&self, account: &str) -> Result<(), Error> {
        self.call("Resume", &(account,)).await
    }

    /// Lets the account's large files go on the metered network there is now (DESIGN §5.4).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_status`].
    pub async fn sync_anyway(&self, account: &str) -> Result<(), Error> {
        self.call("SyncAnyway", &(account,)).await
    }

    /// The settings that hold for the whole of Asya Drive (DESIGN §9.7).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_status`].
    pub async fn settings(&self) -> Result<Settings, Error> {
        self.call("Settings", &()).await
    }

    /// Turns starting at login on or off (DESIGN §9.2). [`crate::types::LoginAnswer::Asking`] when the
    /// desktop takes longer than a moment.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_status`].
    pub async fn set_start_at_login(&self, on: bool) -> Result<StartAtLogin, Error> {
        self.call("SetStartAtLogin", &(on,)).await
    }

    /// Shows the tray icon or takes it away (DESIGN §9.2).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_status`].
    pub async fn set_show_tray(&self, shown: bool) -> Result<(), Error> {
        self.call("SetShowTray", &(shown,)).await
    }

    /// Keeps whether the window is light or dark (DESIGN §9.2).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_status`].
    pub async fn set_appearance(&self, appearance: Appearance) -> Result<(), Error> {
        self.call("SetAppearance", &(appearance,)).await
    }

    /// Whether large files wait on a metered network (DESIGN §9.3).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_status`].
    pub async fn set_pause_on_metered(&self, on: bool) -> Result<(), Error> {
        self.call("SetPauseOnMetered", &(on,)).await
    }

    /// The page a notification or the tray asked the window for, once (own).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_problem`].
    pub async fn take_requested_page(&self) -> Result<RequestedPage, Error> {
        self.call("TakeRequestedPage", &()).await
    }

    /// What "Save diagnostics" would save, for the user to read (DESIGN §9.5), with the names of files,
    /// folders and accounts if `include_names` (own). The daemon keeps it for this connection.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_problem`].
    pub async fn prepare_diagnostics(
        &self,
        include_names: bool,
    ) -> Result<DiagnosticsPreview, Error> {
        self.call("PrepareDiagnostics", &(include_names,)).await
    }

    /// Writes the archive of the report `id` into `file`, a regular file open for writing, in place of
    /// what it holds (own).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_problem`]; `UnknownCheck` when the report is not kept any more: prepare
    /// it again; `Failed` when the file cannot be written, which is empty then.
    pub async fn save_diagnostics(&self, id: &str, file: BorrowedFile<'_>) -> Result<(), Error> {
        self.call("SaveDiagnostics", &(id, files::send(file))).await
    }

    /// Stops the daemon, and the window with it (DESIGN §4.5) (own).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_problem`].
    pub async fn quit(&self) -> Result<(), Error> {
        self.call("Quit", &()).await
    }

    /// Which folders become ordinary ones before the programs are removed, and how many files in them are online only
    /// (own). Nothing changes.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::change_files`].
    pub async fn before_removal(&self) -> Result<Removal, Error> {
        self.call_if_known("BeforeRemoval", &()).await
    }

    /// Makes them ordinary folders and stops the daemon, unless more than `online_only` files are online only (own). It
    /// can take minutes with many files.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::change_files`].
    pub async fn make_ready_for_removal(&self, online_only: u64) -> Result<Removal, Error> {
        self.call_if_known("MakeReadyForRemoval", &(online_only,))
            .await
    }

    /// Asks GitHub whether there is a newer version (own): only for a user who asked for it (DESIGN §21). The
    /// answer takes up to 15 seconds; how it ended is in it, being offline included.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_problem`]; a daemon older than this method answers [`Error::Call`].
    pub async fn check_new_version(&self) -> Result<NewVersion, Error> {
        self.call("CheckNewVersion", &()).await
    }

    /// Ends [`DaemonClient::check_new_version`], which then answers `cancelled`, for everybody who waits for
    /// it (own). Nothing happens when nothing is asked.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::check_new_version`].
    pub async fn cancel_new_version(&self) -> Result<(), Error> {
        self.call("CancelNewVersion", &()).await
    }

    // Files on demand (DESIGN §20). With a daemon that does not have them, each of these ends with
    // `Error::NotSupported`.

    /// As [`DaemonClient::finish_setup`], and says how the files are to be kept (own). On a Mac the token may be
    /// absent with [`FilesMode::WhenOpened`], as the system chooses the folder.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::finish_setup`]; [`Error::NotSupported`].
    pub async fn finish_setup_as(
        &self,
        account: &str,
        check_token: Option<&str>,
        excluded: &[&str],
        files: FilesMode,
    ) -> Result<SetupAnswer, Error> {
        let body = (account, check_token.unwrap_or_default(), excluded, files);
        self.call_if_known("FinishSetupAs", &body).await
    }

    /// How the account's files are kept, and what of them is on this computer (DESIGN §20.4, §20.5).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_status`]; `NoSyncRoot`; [`Error::NotSupported`].
    pub async fn files_here(&self, account: &str) -> Result<FilesHere, Error> {
        self.call_if_known("FilesHere", &(account,)).await
    }

    /// Changes how the account's files are kept (own). With `free_up`, and [`FilesMode::WhenOpened`], what is
    /// safely on the drive leaves this computer once it is changed. [`FilesMode::WhenOpened`] while it changes to
    /// [`FilesMode::Everything`] stops that.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_problem`]; `NoSyncRoot`; [`Error::NotSupported`].
    pub async fn change_files(
        &self,
        account: &str,
        files: FilesMode,
        free_up: bool,
    ) -> Result<ChangeFilesAnswer, Error> {
        self.call_if_known("ChangeFiles", &(account, files, free_up))
            .await
    }

    /// Where the account's files can go when everything is to be kept (own), where the system chose their folder:
    /// [`WhenOpened::folder_by_system`](crate::types::WhenOpened::folder_by_system). In a new folder in `folder`, or
    /// without one the place that is proposed. Nothing changes.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::change_files`]; `InvalidArgument` where the files have a place of their own.
    pub async fn place_for_files(
        &self,
        account: &str,
        folder: Option<&str>,
    ) -> Result<FolderCheck, Error> {
        self.call_if_known("PlaceForFiles", &(account, folder.unwrap_or_default()))
            .await
    }

    /// As [`DaemonClient::change_files`] with [`FilesMode::Everything`], into a folder at `path`, which
    /// [`DaemonClient::place_for_files`] gave (own). Should something have that name by the time the files move, theirs
    /// gets a number.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::place_for_files`].
    pub async fn keep_everything_in(
        &self,
        account: &str,
        path: &str,
    ) -> Result<ChangeFilesAnswer, Error> {
        self.call_if_known("KeepEverythingIn", &(account, path))
            .await
    }

    /// At most `limit` of what is always kept, after the one with this path (own).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::change_files`].
    pub async fn list_always_kept(
        &self,
        account: &str,
        after: Option<&str>,
        limit: u32,
    ) -> Result<AlwaysKeptPage, Error> {
        let body = (account, after.unwrap_or_default(), limit);
        self.call_if_known("ListAlwaysKept", &body).await
    }

    /// Always keeps `paths` on this computer, or no longer (own). `grace` is for the latter, as with
    /// [`DaemonClient::apply_selection`]; nothing is removed by it. Without an `account` the daemon finds that of
    /// each path, which takes [`PathsAre::Local`].
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::change_files`]; [`Error::Paths`] for paths [`check_paths`](crate::types::check_paths)
    /// does not take, which are not sent; `InvalidArgument` for no path.
    pub async fn set_always_kept(
        &self,
        account: Option<&str>,
        (are, paths): (PathsAre, &[Vec<u8>]),
        (kept, grace): (bool, u32),
        tell: TellBy,
    ) -> Result<FilesAnswer, Error> {
        let body = (account.unwrap_or_default(), are, paths, kept, grace, tell);
        self.call_for_paths("SetAlwaysKept", (are, paths), &body)
            .await
    }

    /// Frees the space of `paths`, or with none of everything that isn't always kept, once `grace` seconds are
    /// over (own). Only what the drive is known to have goes. [`FilesAnswer::change`] is what
    /// [`DaemonClient::freed_up`] takes. The account as for [`DaemonClient::set_always_kept`].
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::set_always_kept`]; no path is refused only with [`TellBy::Notification`].
    /// `InvalidArgument` also for no account with [`TellBy::Answer`]: [`DaemonClient::freed_up`] needs one.
    pub async fn free_up_space(
        &self,
        account: Option<&str>,
        (are, paths): (PathsAre, &[Vec<u8>]),
        grace: u32,
        tell: TellBy,
    ) -> Result<FilesAnswer, Error> {
        let body = (account.unwrap_or_default(), are, paths, grace, tell);
        self.call_for_paths("FreeUpSpace", (are, paths), &body)
            .await
    }

    /// Downloads what of `paths` is online only, once: a new version does not come by itself (own). The account
    /// as for [`DaemonClient::set_always_kept`].
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::set_always_kept`].
    pub async fn download_now(
        &self,
        account: Option<&str>,
        (are, paths): (PathsAre, &[Vec<u8>]),
        tell: TellBy,
    ) -> Result<FilesAnswer, Error> {
        let body = (account.unwrap_or_default(), are, paths, tell);
        self.call_for_paths("DownloadNow", (are, paths), &body)
            .await
    }

    /// How the freeing `change` of this connection ended, or how far it is (own).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::change_files`]; `UnknownChange`.
    pub async fn freed_up(&self, account: &str, change: &str) -> Result<FreedUp, Error> {
        self.call_if_known("FreedUp", &(account, change)).await
    }

    /// Stops the download [`Transfer::fetch`](crate::types::Transfer::fetch) names (own). One that has ended is no
    /// error.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::change_files`].
    pub async fn stop_fetch(&self, account: &str, fetch: u64) -> Result<(), Error> {
        self.call_if_known("StopFetch", &(account, fetch)).await
    }

    /// The files of the account that could not be opened (own).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::change_files`].
    pub async fn files_not_opened(&self, account: &str) -> Result<FilesNotOpened, Error> {
        self.call_if_known("FilesNotOpened", &(account,)).await
    }

    /// The user has read of them (own).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::change_files`].
    pub async fn dismiss_files_not_opened(&self, account: &str) -> Result<(), Error> {
        self.call_if_known("DismissFilesNotOpened", &(account,))
            .await
    }

    // SharePoint libraries (DESIGN §22). With a daemon that does not have them, each of these ends with
    // `Error::NotSupported`. Every other call that takes an account takes a library's id too, but those about the
    // sign-in, the storage and the name.

    /// The libraries, in the order they were added.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::list_accounts`]; [`Error::NotSupported`].
    pub async fn list_libraries(&self) -> Result<Vec<LibrarySummary>, Error> {
        self.call_if_known("ListLibraries", &()).await
    }

    /// What only the library has: its address, its organisation, whether changes can reach it (own).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_problem`]; `InvalidArgument` for an account; [`Error::NotSupported`].
    pub async fn library_details(&self, library: &str) -> Result<LibraryDetails, Error> {
        self.call_if_known("LibraryDetails", &(library,)).await
    }

    /// Whether the account may look for sites (own). With `again` Microsoft is asked also when it refused a moment ago.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_problem`]; `InvalidArgument` for a library; [`Error::NotSupported`].
    pub async fn sites_access(
        &self,
        account: &str,
        again: bool,
    ) -> Result<SitesAccessAnswer, Error> {
        self.call_if_known("SitesAccess", &(account, again)).await
    }

    /// Signs the account in once more, for one permission more (own); the sign-in's id, whose steps come as
    /// `SignInProgress`. The sign-in of before stays until this one succeeded, as the same account.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::reauthenticate_account`]; `InvalidArgument` for an account that is no organisation's;
    /// [`Error::NotSupported`].
    pub async fn begin_permission(
        &self,
        account: &str,
        permission: Permission,
    ) -> Result<String, Error> {
        self.call_if_known("BeginPermission", &(account, permission))
            .await
    }

    /// The sites that match `words`, or without any those the user follows (own). `next` is that of the page before;
    /// it holds for this connection only. A new question ends the one before.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::sites_access`]; `InvalidArgument` for a list that does not go on.
    pub async fn find_sites(
        &self,
        account: &str,
        words: &str,
        next: Option<&str>,
    ) -> Result<SitePage, Error> {
        let body = (account, words, next.unwrap_or_default());
        self.call_if_known("FindSites", &body).await
    }

    /// The libraries of a site [`DaemonClient::find_sites`] or [`DaemonClient::look_at_address`] gave (own).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::find_sites`].
    pub async fn site_libraries(
        &self,
        account: &str,
        site: &str,
        next: Option<&str>,
    ) -> Result<SiteLibraryPage, Error> {
        let body = (account, site, next.unwrap_or_default());
        self.call_if_known("SiteLibraries", &body).await
    }

    /// Where a pasted address leads (own).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::sites_access`].
    pub async fn look_at_address(
        &self,
        account: &str,
        address: &str,
    ) -> Result<AddressAnswer, Error> {
        self.call_if_known("LookAtAddress", &(account, address))
            .await
    }

    /// The shortcuts in the account's own drive that lead into a library (own).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::sites_access`]; `TreeNotReady` before anything of the drive was read.
    pub async fn library_shortcuts(&self, account: &str) -> Result<LibraryShortcuts, Error> {
        self.call_if_known("LibraryShortcuts", &(account,)).await
    }

    /// Adds the library with the drive `drive` below the account (own): its setup is to be finished as an account's
    /// is. `starts_with` is the folder that alone starts checked there.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::sites_access`]; `TooManyAccounts`; `Busy` while the account is being signed out; `Failed`
    /// when it could not be kept.
    pub async fn add_library(
        &self,
        account: &str,
        drive: &str,
        starts_with: Option<&StartFolder>,
    ) -> Result<AddLibraryAnswer, Error> {
        let folder = starts_with.map_or("", |folder| folder.id.as_str());
        let name = starts_with.and_then(|folder| folder.name.as_deref());
        let body = (account, drive, folder, name.unwrap_or_default());
        self.call_if_known("AddLibrary", &body).await
    }

    /// Ends syncing the library, or its unfinished setup (own). Every file stays but those that are online only,
    /// and nothing changes on the site.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::library_details`]; `Busy` when it is ending already; `Failed` when it goes on.
    pub async fn stop_library(&self, library: &str) -> Result<(), Error> {
        self.call_if_known("StopLibrary", &(library,)).await
    }

    /// Ends the library as [`DaemonClient::stop_library`] does, but only while its setup is not finished (own): one that
    /// somebody finished setting up meanwhile stays as it is. Whether it ended.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::stop_library`].
    pub async fn cancel_library(&self, library: &str) -> Result<bool, Error> {
        self.call_if_known("CancelLibrary", &(library,)).await
    }

    /// Counts the library as one that takes changes until an upload says otherwise (own).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::library_details`]; `Failed` when that could not be kept.
    pub async fn try_writing_again(&self, library: &str) -> Result<(), Error> {
        self.call_if_known("TryWritingAgain", &(library,)).await
    }

    /// The user has read that the library takes no changes
    /// ([`LibraryDetails::read_only_news`](crate::types::LibraryDetails::read_only_news)) (own).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::library_details`]; `Failed` when that could not be kept.
    pub async fn dismiss_read_only(&self, library: &str) -> Result<(), Error> {
        self.call_if_known("DismissReadOnly", &(library,)).await
    }

    /// Opens the account's folder in the file manager (DESIGN §5.8); `activation_token` may be empty.
    /// .
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_status`]; `NoSyncRoot`.
    pub async fn open_sync_root(
        &self,
        account: &str,
        activation_token: Option<&str>,
    ) -> Result<ShowResult, Error> {
        self.call(
            "OpenSyncRoot",
            &(account, activation_token.unwrap_or_default()),
        )
        .await
    }

    /// Shows something in the account's folder, by its path in it, in the file manager; it is never
    /// opened (DESIGN §5.8).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_status`]; `NoSyncRoot`.
    pub async fn show_in_folder(
        &self,
        account: &str,
        path: &str,
        activation_token: Option<&str>,
    ) -> Result<ShowResult, Error> {
        self.call(
            "ShowInFolder",
            &(account, path, activation_token.unwrap_or_default()),
        )
        .await
    }

    /// Calls `method` of [`INTERFACE`]; never starts anything.
    async fn call<B, R>(&self, method: &str, body: &B) -> Result<R, Error>
    where
        B: serde::Serialize + zbus::zvariant::DynamicType,
        R: for<'d> serde::Deserialize<'d> + zbus::zvariant::Type,
    {
        let reply: Option<R> = self
            .methods
            .call_with_flags(method, MethodFlags::NO_AUTO_START, body)
            .await
            .map_err(|error| self.failed(error))?;
        // `call_with_flags` returns `None` only for `NO_REPLY_EXPECTED`, which we never set.
        reply.ok_or(Error::Call(zbus::Error::InvalidReply))
    }

    /// [`DaemonClient::call_if_known`] of a method about `paths`, which are checked before they are sent.
    async fn call_for_paths<B>(
        &self,
        method: &str,
        (are, paths): (PathsAre, &[Vec<u8>]),
        body: &B,
    ) -> Result<FilesAnswer, Error>
    where
        B: serde::Serialize + zbus::zvariant::DynamicType,
    {
        check_paths(are, paths)?;
        self.call_if_known(method, body).await
    }

    /// [`DaemonClient::call`] of a method an older daemon does not have.
    async fn call_if_known<B, R>(&self, method: &str, body: &B) -> Result<R, Error>
    where
        B: serde::Serialize + zbus::zvariant::DynamicType,
        R: for<'d> serde::Deserialize<'d> + zbus::zvariant::Type,
    {
        self.call(method, body).await.map_err(unsupported)
    }

    /// What a call's error means. Without a bus nobody says that the daemon is gone: the connection ends.
    fn failed(&self, error: zbus::Error) -> Error {
        let connection = self.connection();
        let ended = matches!(&error, zbus::Error::InputOutput(io) if io.kind() != std::io::ErrorKind::TimedOut);
        if !connection.is_bus() && (ended || connection.is_closed()) {
            return Error::NotRunning;
        }
        call_error(error)
    }

    /// Reads a property of [`INTERFACE`]. A call to a unique name cannot start anything; the
    /// flag says so to the bus as well.
    async fn property<T>(&self, name: &str) -> Result<T, Error>
    where
        T: TryFrom<OwnedVariant>,
        T::Error: Into<zbus::Error>,
    {
        let reply: Option<OwnedVariant> = self
            .properties
            .call_with_flags("Get", MethodFlags::NO_AUTO_START, &(INTERFACE, name))
            .await
            .map_err(|error| self.failed(error))?;
        // `call_with_flags` returns `None` only for `NO_REPLY_EXPECTED`, which we never set.
        let value = reply.ok_or(Error::Call(zbus::Error::InvalidReply))?;
        T::try_from(value).map_err(|error| Error::Call(error.into()))
    }
}

/// The bus's answer when the daemon disconnected during the call or did not answer in time:
/// about the daemon, not a refusal.
const NO_REPLY: &str = "org.freedesktop.DBus.Error.NoReply";

/// What the daemon tells without being asked, from [`DaemonClient::signals`]. It ends with the connection.
#[derive(Debug)]
pub struct Signals(MessageStream);

impl Signals {
    /// The sign-in and its step that `signal` tells of; `None` for any other signal.
    #[must_use]
    pub fn sign_in_step(signal: &Message) -> Option<(String, SignInStep)> {
        if signal.header().member()?.as_str() != "SignInProgress" {
            return None;
        }
        let (id, step, data): (String, String, StepData) = signal.body().deserialize().ok()?;
        Some((id, SignInStep::from_wire(&step, data)))
    }
}

impl Stream for Signals {
    type Item = Message;

    fn poll_next(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        // An error is the end of the connection.
        Pin::new(&mut self.get_mut().0)
            .poll_next(context)
            .map(|message| message.and_then(Result::ok))
    }
}

/// Maps the error of a call to the checked owner to who answered and why.
///
/// zbus keeps the name of an error reply but, for the bus's own names, not the reply itself, so
/// the mapping goes by name; it holds because the daemon's own errors are named under
/// [`crate::ERROR_PREFIX`] (see the crate's "Error names"):
///
/// - `ServiceUnknown` (dbus-daemon) and `NameHasNoOwner` (dbus-broker): [`Error::NotRunning`],
///   the owner's unique name is gone;
/// - [`crate::NOT_ALLOWED`]: [`Error::NotAllowed`], the daemon did not take us for its own;
/// - the answers of [`SERVICE_ANSWERS`] and `NoReply`: [`Error::Call`];
/// - any other `org.freedesktop.DBus.Error.*`: [`Error::Refused`];
/// - everything else (the daemon's own errors, local failures, timeouts): [`Error::Call`].
fn call_error(error: zbus::Error) -> Error {
    let Some(name) = error_name(&error) else {
        return Error::Call(error);
    };
    match name.as_str() {
        "org.freedesktop.DBus.Error.ServiceUnknown"
        | "org.freedesktop.DBus.Error.NameHasNoOwner" => Error::NotRunning,
        crate::NOT_ALLOWED => Error::NotAllowed(error),
        name if name == NO_REPLY || SERVICE_ANSWERS.contains(&name) => Error::Call(error),
        name if name.starts_with(BUS_ERRORS) => Error::Refused(error),
        _ => Error::Call(error),
    }
}

/// The answers that say that the daemon does not have a method: its object server's, when it is older, and its
/// own.
const NOT_KNOWN: [&str; 2] = [
    "org.freedesktop.DBus.Error.UnknownMethod",
    "io.github.dogusp.AsyaDrive.Error.NotSupported",
];

/// Tells the error of a daemon without the method that was called from one of a call that failed.
fn unsupported(error: Error) -> Error {
    match error {
        Error::Call(error)
            if error_name(&error).is_some_and(|name| NOT_KNOWN.contains(&name.as_str())) =>
        {
            Error::NotSupported(error)
        }
        other => other,
    }
}

/// Finds the way to the daemon, starts it when `activation` allows it, checks with `check` who
/// answers there and returns a client pinned to it: what the CLI does before
/// anything else.
///
/// # Errors
///
/// [`Error::SessionBus`] when there is no way to it; the errors of [`start_daemon`]
/// with [`Activation::Allow`]; [`Error::NotRunning`] when nobody owns the name;
/// [`Error::NotOurs`] when its owner failed the check; [`Error::Proxy`] when the client cannot
/// be created; [`Error::TimedOut`] when all of it took more than 25 seconds.
pub async fn connect(check: &OwnerCheck, activation: Activation) -> Result<DaemonClient, Error> {
    tokio::time::timeout(CONNECT_TIMEOUT, async {
        let route = open_route().await?;
        connect_unbounded(&route, check, activation).await
    })
    .await
    .unwrap_or(Err(Error::TimedOut))
}

/// How long [`connect`] and [`connect_on`] may take as a whole: the bus's own activation
/// timeout, which bounds the start, and the owner check's five seconds well inside it.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(25);

/// [`connect`] on a way already open, bounded the same way.
///
/// # Errors
///
/// As [`connect`], without [`Error::SessionBus`].
pub async fn connect_on(
    route: &Route,
    check: &OwnerCheck,
    activation: Activation,
) -> Result<DaemonClient, Error> {
    connect_on_within(route, check, activation, CONNECT_TIMEOUT).await
}

/// [`connect_on`] within `limit`.
pub(crate) async fn connect_on_within(
    route: &Route,
    check: &OwnerCheck,
    activation: Activation,
    limit: Duration,
) -> Result<DaemonClient, Error> {
    tokio::time::timeout(limit, connect_unbounded(route, check, activation))
        .await
        .unwrap_or(Err(Error::TimedOut))
}

async fn connect_unbounded(
    route: &Route,
    check: &OwnerCheck,
    activation: Activation,
) -> Result<DaemonClient, Error> {
    if activation == Activation::Allow {
        start_daemon(route).await?;
    }
    let owner = check
        .check(route, None)
        .await
        .map_err(|error| match error {
            OwnerError::NotRunning => Error::NotRunning,
            other => Error::NotOurs(other),
        })?;
    DaemonClient::new(route, owner).await
}

#[cfg(test)]
mod tests {
    use super::{Error, NOT_KNOWN, call_error, unsupported};
    use crate::error::testing::{keeps_the_message, kind, reply};

    /// Error names a call to the checked owner is answered with, and what they map to.
    const CALL_CASES: &[(&str, &str)] = &[
        // The owner's unique name is gone: dbus-daemon, dbus-broker.
        ("org.freedesktop.DBus.Error.ServiceUnknown", "NotRunning"),
        ("org.freedesktop.DBus.Error.NameHasNoOwner", "NotRunning"),
        ("org.freedesktop.DBus.Error.AccessDenied", "Refused"),
        ("org.freedesktop.DBus.Error.LimitsExceeded", "Refused"),
        ("org.freedesktop.DBus.Error.NoMemory", "Refused"),
        ("org.freedesktop.DBus.Error.TimedOut", "Refused"),
        ("org.freedesktop.DBus.Error.Failed", "Refused"),
        ("org.freedesktop.DBus.Error.Spawn.ChildExited", "Refused"),
        ("org.freedesktop.DBus.Error.NoReply", "Call"),
        ("org.freedesktop.DBus.Error.UnknownProperty", "Call"),
        ("org.freedesktop.DBus.Error.UnknownMethod", "Call"),
        ("org.freedesktop.DBus.Error.UnknownObject", "Call"),
        ("org.freedesktop.DBus.Error.UnknownInterface", "Call"),
        ("org.freedesktop.DBus.Error.InvalidArgs", "Call"),
        ("io.github.dogusp.AsyaDrive.Error.Unknown", "Call"),
        ("io.github.dogusp.AsyaDrive.Error.Failed", "Call"),
        ("io.github.dogusp.AsyaDrive.Error.NotAllowed", "NotAllowed"),
        ("org.freedesktop.systemd1.NoSuchUnit", "Call"),
    ];

    #[test]
    fn call_errors_map_to_typed_errors() {
        for &(name, expected) in CALL_CASES {
            let mapped = call_error(reply(name));
            assert_eq!(kind(&mapped), expected, "{name}");
            keeps_the_message(name, &mapped);
        }
    }

    /// Only the answers that say so make a call one the daemon does not have.
    #[test]
    fn an_older_daemon_is_told_from_a_call_that_failed() {
        for name in NOT_KNOWN {
            let mapped = unsupported(call_error(reply(name)));
            assert_eq!(kind(&mapped), "NotSupported", "{name}");
            keeps_the_message(name, &mapped);
        }
        for &(name, expected) in CALL_CASES {
            if !NOT_KNOWN.contains(&name) {
                assert_eq!(
                    kind(&unsupported(call_error(reply(name)))),
                    expected,
                    "{name}"
                );
            }
        }
    }

    #[test]
    fn local_failures_are_call_errors() {
        assert!(matches!(
            call_error(zbus::Error::InvalidReply),
            Error::Call(_)
        ));
    }

    use zbus::proxy::Defaults;

    /// The generated proxy has the published interface and path, and no destination of its own:
    /// it is addressed to a checked owner or, in the daemon's tests, explicitly.
    #[test]
    fn the_proxy_has_the_published_names_and_no_default_destination() {
        use super::DaemonProxy;
        let interface = DaemonProxy::INTERFACE.as_ref().map(ToString::to_string);
        let path = DaemonProxy::PATH.as_ref().map(ToString::to_string);

        assert_eq!(interface.as_deref(), Some(crate::INTERFACE));
        assert_eq!(DaemonProxy::DESTINATION, &None);
        assert_eq!(path.as_deref(), Some(crate::OBJECT_PATH));
    }
}
