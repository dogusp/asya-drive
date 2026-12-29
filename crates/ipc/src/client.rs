//! The client side of the daemon's interface: starting the daemon, the client the window and the
//! CLI call it through once its owner is checked ([`crate::OwnerCheck`]), and a watch on whether
//! it runs.

use std::{
    os::fd::BorrowedFd,
    pin::Pin,
    task::{Context, Poll},
    time::Duration,
};

use futures_core::Stream;
use zbus::{
    Connection, OwnedVariant, Proxy,
    fdo::{self, DBusProxy, NameOwnerChangedStream, StartServiceReply},
    names::{BusName, OwnedUniqueName, WellKnownName},
    proxy,
    proxy::{CacheProperties, MethodFlags},
};

use crate::{
    BUS_NAME, CheckedOwner, Error, INTERFACE, OBJECT_PATH, OwnerCheck, OwnerError,
    error::{SERVICE_ANSWERS, error_name},
    types::{
        AccountDetails, AccountProblem, AccountStatus, AccountStorage, AccountSummary,
        ActivityPage, AdoptResult, Appearance, ChangeOutcome, ChangeStep, ClientCheck, ClientDraft,
        ConflictAnswer, ConflictPage, DiagnosticsPreview, DriveAdoption, FolderCheck,
        FolderTreeStatus, FolderTreeSummary, FoundFolder, GooglePage, IssueGroup, IssuePage,
        IssueSection, KeptVersion, LinkAnswer, Page, PastedAddress, PendingSelection,
        RemoteFolderPage, RemoteOtherPage, RenameResult, RequestedPage, SafetyStop,
        SecretStoreState, Selection, SelectionAnswer, SelectionPreview, Settings, SetupAnswer,
        ShowResult, SignOutData, StartAtLogin, StepData, StopAnswer, StopChoice, StopFilePage,
        StopSort, SyncIssues, SyncProgress, SyncRootStatus, UnusableItemPage, WhenStoreUnreachable,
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
    fn read_client_file(&self, file: zbus::Fd<'_>) -> zbus::Result<ClientDraft>;

    /// Checks a client of Google's as it was typed.
    #[zbus(no_autostart)]
    fn check_client(&self, client_id: &str, secret: zbus::Fd<'_>) -> zbus::Result<ClientCheck>;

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
    fn save_diagnostics(&self, id: &str, file: zbus::Fd<'_>) -> zbus::Result<()>;

    /// Stops the daemon (DESIGN §4.5).
    #[zbus(no_autostart)]
    fn quit(&self) -> zbus::Result<()>;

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

/// Asks the bus to start the daemon through D-Bus activation (`StartServiceByName`), and waits
/// until its name has an owner. The question goes to the bus alone: nothing is sent to whoever
/// owns the name, which has not been checked yet.
///
/// # Errors
///
/// - [`Error::NotRunning`] when the bus has nothing to start: no daemon is installed as a
///   D-Bus service for this session (`ServiceUnknown`, and the name is not among the bus's
///   activatable names) and nobody owns the name. A name owned without a service file (a daemon
///   started by hand) is [`Started::AlreadyRunning`].
/// - [`Error::ActivationFailed`] when the start failed: dbus-daemon's `Spawn.*`, a
///   `org.freedesktop.systemd1.*` error when systemd starts the service, dbus-broker's
///   `NameHasNoOwner` ("Could not activate remote peer …"), or `ServiceUnknown` for a name the
///   bus lists as activatable (dbus-broker's answer to `StartServiceByName` when the unit
///   fails).
/// - [`Error::Refused`] for the bus's other errors, [`Error::Call`] when the call failed on our
///   side.
pub async fn start_daemon(connection: &Connection) -> Result<Started, Error> {
    let bus = DBusProxy::builder(connection)
        .cache_properties(CacheProperties::No)
        .build()
        .await
        .map_err(Error::Proxy)?;
    let name = WellKnownName::from_static_str_unchecked(BUS_NAME);
    match bus.start_service_by_name(name.clone(), 0).await {
        Ok(StartServiceReply::Success) => Ok(Started::Started),
        Ok(StartServiceReply::AlreadyRunning) => Ok(Started::AlreadyRunning),
        Err(error) => {
            let error = zbus::Error::from(error);
            if error_name(&error).is_none_or(|name| name.as_str() != SERVICE_UNKNOWN) {
                return Err(start_error(error));
            }
            // "Unknown" says too little on its own: dbus-daemon looks for a service file before
            // it looks at the name, so a daemon started by hand with none installed is unknown
            // to it; and dbus-broker answers a unit that failed to start the same way.
            let owned = bus
                .name_has_owner(BusName::from(name))
                .await
                .map_err(|error| start_error(error.into()))?;
            let activatable = !owned
                && bus
                    .list_activatable_names()
                    .await
                    .map_err(|error| start_error(error.into()))?
                    .iter()
                    .any(|activatable| activatable.as_str() == BUS_NAME);
            unknown_service(error, owned, activatable)
        }
    }
}

/// The error name of a `StartServiceByName` that found nothing to start, or a start that failed
/// (dbus-broker).
const SERVICE_UNKNOWN: &str = "org.freedesktop.DBus.Error.ServiceUnknown";

/// What a `ServiceUnknown` answer to `StartServiceByName` means, from whether the name has an
/// owner now and whether the bus lists it as activatable: a running owner is
/// [`Started::AlreadyRunning`], an activatable name a failed start, anything else nothing
/// installed.
fn unknown_service(error: zbus::Error, owned: bool, activatable: bool) -> Result<Started, Error> {
    if owned {
        Ok(Started::AlreadyRunning)
    } else if activatable {
        Err(Error::ActivationFailed(error))
    } else {
        Err(Error::NotRunning)
    }
}

/// Maps the error of `StartServiceByName`, which the bus itself answers, by name:
///
/// - `ServiceUnknown`: [`Error::NotRunning`], nothing to start;
/// - `NameHasNoOwner`, `Spawn.*` and `org.freedesktop.systemd1.*`: [`Error::ActivationFailed`];
/// - any other `org.freedesktop.DBus.Error.*`: [`Error::Refused`];
/// - everything else (local failures): [`Error::Call`].
fn start_error(error: zbus::Error) -> Error {
    let Some(name) = error_name(&error) else {
        return Error::Call(error);
    };
    match name.as_str() {
        "org.freedesktop.DBus.Error.ServiceUnknown" => Error::NotRunning,
        "org.freedesktop.DBus.Error.NameHasNoOwner" => Error::ActivationFailed(error),
        name if name.starts_with(SPAWN_ERRORS) || name.starts_with(SYSTEMD_ERRORS) => {
            Error::ActivationFailed(error)
        }
        name if name.starts_with(BUS_ERRORS) => Error::Refused(error),
        _ => Error::Call(error),
    }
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
    /// A client for `owner` on `connection`, which must be connected to the bus `owner` was
    /// checked on. Makes no call yet.
    ///
    /// # Errors
    ///
    /// [`Error::NotOurs`] with [`OwnerError::OtherBus`] when `owner` was checked on another
    /// bus; [`Error::Proxy`] when the proxy cannot be created on the connection.
    pub async fn new(connection: &Connection, owner: CheckedOwner) -> Result<Self, Error> {
        if !owner.is_on(connection) {
            return Err(Error::NotOurs(OwnerError::OtherBus));
        }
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
    pub async fn read_client_file(&self, file: BorrowedFd<'_>) -> Result<ClientDraft, Error> {
        self.call("ReadClientFile", &(zbus::Fd::from(file),)).await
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
        secret: BorrowedFd<'_>,
    ) -> Result<ClientCheck, Error> {
        self.call("CheckClient", &(client_id, zbus::Fd::from(secret)))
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
    pub async fn save_diagnostics(&self, id: &str, file: BorrowedFd<'_>) -> Result<(), Error> {
        self.call("SaveDiagnostics", &(id, zbus::Fd::from(file)))
            .await
    }

    /// Stops the daemon, and the window with it (DESIGN §4.5) (own).
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::account_problem`].
    pub async fn quit(&self) -> Result<(), Error> {
        self.call("Quit", &()).await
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
            .map_err(call_error)?;
        // `call_with_flags` returns `None` only for `NO_REPLY_EXPECTED`, which we never set.
        reply.ok_or(Error::Call(zbus::Error::InvalidReply))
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
            .map_err(call_error)?;
        // `call_with_flags` returns `None` only for `NO_REPLY_EXPECTED`, which we never set.
        let value = reply.ok_or(Error::Call(zbus::Error::InvalidReply))?;
        T::try_from(value).map_err(|error| Error::Call(error.into()))
    }
}

/// The bus's error names, all under this prefix.
const BUS_ERRORS: &str = "org.freedesktop.DBus.Error.";

/// dbus-daemon's errors for a program it could not start.
const SPAWN_ERRORS: &str = "org.freedesktop.DBus.Error.Spawn.";

/// systemd's errors, which the bus passes on when it starts a service through systemd.
const SYSTEMD_ERRORS: &str = "org.freedesktop.systemd1.";

/// The bus's answer when the daemon disconnected during the call or did not answer in time:
/// about the daemon, not a refusal.
const NO_REPLY: &str = "org.freedesktop.DBus.Error.NoReply";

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

/// Connects to the session bus, starts the daemon when `activation` allows it, checks who owns
/// its name with `check` and returns a client pinned to that owner: what the CLI does before
/// anything else.
///
/// # Errors
///
/// [`Error::SessionBus`] when the session bus cannot be reached; the errors of [`start_daemon`]
/// with [`Activation::Allow`]; [`Error::NotRunning`] when nobody owns the name;
/// [`Error::NotOurs`] when its owner failed the check; [`Error::Proxy`] when the client cannot
/// be created; [`Error::TimedOut`] when all of it took more than 25 seconds.
pub async fn connect(check: &OwnerCheck, activation: Activation) -> Result<DaemonClient, Error> {
    tokio::time::timeout(CONNECT_TIMEOUT, async {
        let connection = Connection::session().await.map_err(Error::SessionBus)?;
        connect_unbounded(&connection, check, activation).await
    })
    .await
    .unwrap_or(Err(Error::TimedOut))
}

/// How long [`connect`] and [`connect_on`] may take as a whole: the bus's own activation
/// timeout, which bounds the start, and the owner check's five seconds well inside it.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(25);

/// [`connect`] on a connection already made, bounded the same way.
///
/// # Errors
///
/// As [`connect`], without [`Error::SessionBus`].
pub async fn connect_on(
    connection: &Connection,
    check: &OwnerCheck,
    activation: Activation,
) -> Result<DaemonClient, Error> {
    connect_on_within(connection, check, activation, CONNECT_TIMEOUT).await
}

/// [`connect_on`] within `limit`.
async fn connect_on_within(
    connection: &Connection,
    check: &OwnerCheck,
    activation: Activation,
    limit: Duration,
) -> Result<DaemonClient, Error> {
    tokio::time::timeout(limit, connect_unbounded(connection, check, activation))
        .await
        .unwrap_or(Err(Error::TimedOut))
}

async fn connect_unbounded(
    connection: &Connection,
    check: &OwnerCheck,
    activation: Activation,
) -> Result<DaemonClient, Error> {
    if activation == Activation::Allow {
        start_daemon(connection).await?;
    }
    let owner = check
        .check(connection, None)
        .await
        .map_err(|error| match error {
            OwnerError::NotRunning => Error::NotRunning,
            other => Error::NotOurs(other),
        })?;
    DaemonClient::new(connection, owner).await
}

/// Watches who owns [`BUS_NAME`] on the bus of `connection`: the stream yields the current
/// owner's unique name first (`None` when no daemon runs), then each change, and ends when the
/// connection closes. It never starts the daemon.
///
/// The bus's owner-change signal is subscribed to before the current owner is asked for, so
/// no change between the two is missed; a value equal to the previous one is not repeated.
///
/// # Errors
///
/// [`Error::Watch`] when the subscription or the question to the bus fails.
pub async fn watch_owner(connection: &Connection) -> Result<OwnerStream, Error> {
    let bus = DBusProxy::new(connection).await.map_err(Error::Watch)?;
    let changes = bus
        .receive_name_owner_changed_with_args(&[(0, BUS_NAME)])
        .await
        .map_err(Error::Watch)?;
    let name = BusName::from(WellKnownName::from_static_str_unchecked(BUS_NAME));
    let current = match bus.get_name_owner(name).await {
        Ok(owner) => Some(owner),
        Err(fdo::Error::NameHasNoOwner(_)) => None,
        Err(error) => return Err(Error::Watch(error.into())),
    };
    Ok(OwnerStream {
        first_pending: true,
        last: current,
        changes,
    })
}

/// The owners of [`BUS_NAME`] over time, from [`watch_owner`]: `Some(unique name)` while a
/// daemon owns the name, `None` while none does.
pub struct OwnerStream {
    /// Whether `last` still holds the owner found when the watch started, not yet yielded.
    first_pending: bool,
    /// The owner last yielded (or about to be, see `first_pending`), so repeats are skipped.
    last: Option<OwnedUniqueName>,
    changes: NameOwnerChangedStream,
}

impl std::fmt::Debug for OwnerStream {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OwnerStream")
            .field("last", &self.last)
            .finish_non_exhaustive()
    }
}

impl Stream for OwnerStream {
    type Item = Option<OwnedUniqueName>;

    fn poll_next(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        if this.first_pending {
            this.first_pending = false;
            return Poll::Ready(Some(this.last.clone()));
        }
        loop {
            let Some(signal) = std::task::ready!(Pin::new(&mut this.changes).poll_next(context))
            else {
                return Poll::Ready(None);
            };
            // The match rule already filters on the name and the bus driver is the sender; a
            // signal whose arguments do not parse cannot come from the bus and is skipped.
            let Ok(arguments) = signal.args() else {
                continue;
            };
            if arguments.name().as_str() != BUS_NAME {
                continue;
            }
            let owner: Option<OwnedUniqueName> = arguments
                .new_owner()
                .as_ref()
                .map(|name| OwnedUniqueName::from(name.to_owned()));
            if this.last == owner {
                continue;
            }
            this.last.clone_from(&owner);
            return Poll::Ready(Some(owner));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{Error, SERVICE_UNKNOWN, Started, call_error, start_error, unknown_service};

    /// An error reply with `name`, as zbus gives it to a caller.
    fn reply(name: &str) -> zbus::Error {
        let call = zbus::message::Message::method_call("/", "Get")
            .destination("io.github.dogusp.AsyaDrive.Daemon")
            .build(&())
            .unwrap();
        let reply = zbus::message::Message::error(&call.header(), name)
            .build(&("a message from the bus",))
            .unwrap();
        zbus::Error::from(reply)
    }

    fn kind(error: &Error) -> &'static str {
        match error {
            Error::NotRunning => "NotRunning",
            Error::ActivationFailed(_) => "ActivationFailed",
            Error::Refused(_) => "Refused",
            Error::Call(_) => "Call",
            Error::NotAllowed(_) => "NotAllowed",
            other => panic!("{other:?}"),
        }
    }

    /// The bus's own message stays with the error.
    fn keeps_the_message(name: &str, error: &Error) {
        if let Error::ActivationFailed(source)
        | Error::Refused(source)
        | Error::Call(source)
        | Error::NotAllowed(source) = error
        {
            assert!(
                source.to_string().contains("a message from the bus"),
                "{name}: {source}"
            );
        }
    }

    /// Error names `StartServiceByName` is answered with, by dbus-daemon and dbus-broker, and
    /// what they map to.
    const START_CASES: &[(&str, &str)] = &[
        ("org.freedesktop.DBus.Error.ServiceUnknown", "NotRunning"),
        (
            "org.freedesktop.DBus.Error.NameHasNoOwner",
            "ActivationFailed",
        ),
        (
            "org.freedesktop.DBus.Error.Spawn.ChildExited",
            "ActivationFailed",
        ),
        (
            "org.freedesktop.DBus.Error.Spawn.ChildSignaled",
            "ActivationFailed",
        ),
        (
            "org.freedesktop.DBus.Error.Spawn.ExecFailed",
            "ActivationFailed",
        ),
        (
            "org.freedesktop.DBus.Error.Spawn.ServiceNotFound",
            "ActivationFailed",
        ),
        (
            "org.freedesktop.DBus.Error.Spawn.FailedToSetup",
            "ActivationFailed",
        ),
        ("org.freedesktop.systemd1.UnitMasked", "ActivationFailed"),
        ("org.freedesktop.systemd1.NoSuchUnit", "ActivationFailed"),
        (
            "org.freedesktop.systemd1.TransactionIsDestructive",
            "ActivationFailed",
        ),
        ("org.freedesktop.DBus.Error.AccessDenied", "Refused"),
        ("org.freedesktop.DBus.Error.LimitsExceeded", "Refused"),
        ("org.freedesktop.DBus.Error.NoMemory", "Refused"),
        ("org.freedesktop.DBus.Error.TimedOut", "Refused"),
        ("org.freedesktop.DBus.Error.Failed", "Refused"),
        // The bus answers StartServiceByName itself: even these are its own.
        ("org.freedesktop.DBus.Error.UnknownMethod", "Refused"),
        ("org.freedesktop.DBus.Error.InvalidArgs", "Refused"),
        ("io.github.dogusp.AsyaDrive.Error.Failed", "Call"),
    ];

    /// `connect_on` is bounded as a whole: here a system manager that never answers holds the
    /// owner check, whose own bound is set far beyond the connect's.
    #[tokio::test]
    async fn connecting_is_bounded_as_a_whole() {
        use asya_drive_test_bus::{Answer, FakeSystemd, TestBus};

        use crate::{DaemonInterface, OwnerCheck, SystemBus, UnitFiles};

        let bus = TestBus::builder().start_or_fail();
        let system_bus = TestBus::builder().start_or_fail();
        let _user_manager = FakeSystemd::serve(&bus, Answer::NoUnit).await.unwrap();
        let _system_manager = FakeSystemd::serve(&system_bus, Answer::Silent)
            .await
            .unwrap();
        let daemon = bus.connect().await.unwrap();
        let _registration = crate::serve(&daemon, DaemonInterface::for_tests("1.0.0"))
            .await
            .unwrap();
        let client = bus.connect().await.unwrap();
        let check = OwnerCheck::systemd_trusting(
            UnitFiles::trusting([], []),
            SystemBus::at(system_bus.address(), [rustix::process::geteuid().as_raw()]),
        )
        .with_timeout(Duration::from_secs(60));
        let started = std::time::Instant::now();
        let result = super::connect_on_within(
            &client,
            &check,
            super::Activation::Never,
            Duration::from_millis(300),
        )
        .await;
        assert!(matches!(result, Err(Error::TimedOut)), "{result:?}");
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(super::CONNECT_TIMEOUT, Duration::from_secs(25));
    }

    /// `ServiceUnknown` is decided by the name's owner and the bus's activatable names: an
    /// owner first (a daemon started by hand), then an activatable name (dbus-broker's answer
    /// for a unit that failed), then nothing installed.
    #[test]
    fn an_unknown_service_is_decided_by_owner_and_activatable_names() {
        let unknown = || reply(SERVICE_UNKNOWN);
        for activatable in [false, true] {
            assert!(matches!(
                unknown_service(unknown(), true, activatable),
                Ok(Started::AlreadyRunning)
            ));
        }
        let failed = unknown_service(unknown(), false, true).unwrap_err();
        assert_eq!(kind(&failed), "ActivationFailed");
        keeps_the_message(SERVICE_UNKNOWN, &failed);
        assert_eq!(
            kind(&unknown_service(unknown(), false, false).unwrap_err()),
            "NotRunning"
        );
    }

    #[test]
    fn start_errors_map_to_typed_errors() {
        for &(name, expected) in START_CASES {
            let mapped = start_error(reply(name));
            assert_eq!(kind(&mapped), expected, "{name}");
            keeps_the_message(name, &mapped);
        }
    }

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

    #[test]
    fn local_failures_are_call_errors() {
        assert!(matches!(
            call_error(zbus::Error::InvalidReply),
            Error::Call(_)
        ));
        assert!(matches!(
            start_error(zbus::Error::InputOutput(
                std::io::Error::from(std::io::ErrorKind::TimedOut).into()
            )),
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
