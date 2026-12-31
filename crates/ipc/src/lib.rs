//! The D-Bus interface between the Asya Drive daemon (`asya-drived`) and its clients, the window
//! (`asya-drive`) and the command-line tool (`asya-drive-cli`).
//!
//! This crate owns the names on the bus ([`BUS_NAME`], [`OBJECT_PATH`], [`INTERFACE`]), the
//! client side ([`start_daemon`], [`OwnerCheck`], [`DaemonClient`], [`connect`],
//! [`watch_owner`], [`DaemonProxy`]), the server side ([`DaemonInterface`], [`Backend`],
//! [`CallerPolicy`], [`serve`], [`emit`]) and the values it carries ([`types`]), so both ends are
//! always built from one definition (ARCHITECTURE §4).
//!
//! # Trusting the name's owner
//!
//! A client sends the daemon nothing before it knows the owner of [`BUS_NAME`] is our daemon:
//! [`OwnerCheck::check`] asks the user's systemd manager, vouched for by the system's, which unit
//! the owner's process runs in (see [`OwnerCheck`]), and [`DaemonClient`], the way the window and
//! the CLI call the daemon, is made only from the [`CheckedOwner`] it returns, on the bus it was
//! checked on, and sends every call to that owner's unique name. A [`DaemonProxy`] made by hand
//! calls whoever owns the well-known name: the workspace's `clippy.toml` refuses
//! `DaemonProxy::new` and `DaemonProxy::builder` outside [`DaemonClient::proxy`], and the tests of
//! the interface itself mark each use they make. Starting the daemon goes to the bus alone
//! ([`start_daemon`], `StartServiceByName`), never to the owner.
//!
//! # In the Flatpak
//!
//! Neither side can look at the other's process there. The daemon serves `io.github.dogusp.AsyaDrive.Handshake1`
//! ([`HANDSHAKE_INTERFACE`]) beside its interface, and nowhere else; [`OwnerCheck::for_this_program`] uses it to have
//! the owner prove that it belongs to the same Flatpak, and to prove the same of this program ([`Handshake`]).
//!
//! | Member | Signature | Meaning |
//! | --- | --- | --- |
//! | `Hello` | `(ay random) → (ay random, ay proof)` | 32 random bytes for 32 of the daemon's and its HMAC-SHA256 |
//! | `Prove` | `(ay proof) → ()` | the caller's HMAC-SHA256, within 30 seconds, one try for each `Hello`; this connection's calls are answered from then on |
//!
//! # Features
//!
//! - `test-support`: the constructors tests use to trust their own unit folders and a fake
//!   system bus (`OwnerCheck::systemd_trusting`, `OwnerCheck::with_timeout`,
//!   `UnitFiles::trusting`, `SystemBus::at`), to take the test program for the daemon's own
//!   caller (`CallerPolicy::trusting`), to give the handshake a key of their own
//!   (`OwnerCheck::handshake`, `CallerPolicy::proving`, `KeyPlace::at`), and a fake core (`testing::FakeBackend`,
//!   `DaemonInterface::for_tests`). Enabled only from dev-dependencies.
//! - `dev-unchecked-daemon`: together with debug assertions (both are needed, since packagers can
//!   turn debug assertions on in a release build), lets [`OwnerCheck::for_this_program`] skip the
//!   check when [`DEVELOPMENT_VARIABLE`] is `1`. Not a default feature; a shipped program's
//!   normal build never enables it (a CI check).
//!
//! # The interface, `io.github.dogusp.AsyaDrive.Daemon1`
//!
//! DESIGN §15.8 decides what the window needs; this is how it is carried. Records are `a{sv}`
//! dictionaries and choices snake-case strings ([`types`]), so a later version adds keys and
//! values without a new interface name; a client reads what it does not know as `Unknown`.
//! "Any" members answer every admitted caller, "own" members only our own window and CLI
//! ([`CallerPolicy`]); everything else gets `io.github.dogusp.AsyaDrive.Error.NotAllowed`.
//!
//! | Member | Kind | Signature | Who | Meaning |
//! | --- | --- | --- | --- | --- |
//! | `Version` | property, constant | `s` | any | the daemon's version, as in its `Cargo.toml` |
//! | `Providers` | property, constant | `a(ss)` | any | `(id, name)` of the providers an account can be added of, in the order to offer them: `("onedrive", "OneDrive")`, and `("google", "Google Drive")` once it is offered |
//! | `RedirectUri` | property, constant | `s` | any | the redirect address a user's own client id registers (`http://localhost`) |
//! | `InstallKind` | property, constant | `s` | any | [`types::InstallKind`]: the package this Asya Drive came in, set when it was built |
//! | `ReleasedAt` | property, constant | `x` | any | the day this version was released, in seconds since 1970; 0 for one that was not |
//! | `ListAccounts` | method | `() → aa{sv}` | any | [`types::AccountSummary`] per account, in the order added |
//! | `AccountStatus` | method | `(s account) → a{sv}` | any | [`types::AccountStatus`] |
//! | `AccountStorage` | method | `(s account) → a{sv}` | any | [`types::AccountStorage`] |
//! | `AccountDetails` | method | `(s account) → a{sv}` | any | [`types::AccountDetails`] |
//! | `AccountProblem` | method | `(s account) → a{sv}` | own | [`types::AccountProblem`]: the details behind an error state |
//! | `CheckNow` | method | `(s account) → ()` | any | check the sign-in and the storage now; ignored while one runs or within 30 s of the last |
//! | `CheckSecretStore` | method | `() → a{sv}` | any | [`types::SecretStoreState`] |
//! | `UnlockKeyring` | method | `() → ()` | any | ask the store to unlock (or create) its default keyring; returns at once |
//! | `BeginSignIn` | method | `(s provider, s client_id) → s id` | own | add an account; `client_id` empty for the built-in one |
//! | `BeginDeviceSignIn` | method | `(s provider, s client_id) → s id` | own | add an account with a code entered on another device; for the command line, when its user asks for it; OneDrive only |
//! | `CancelSignIn` | method | `(s id) → ()` | own | stop a sign-in this connection started |
//! | `SignInAddress` | method | `(s id) → s` | own | the sign-in page's address, for **Copy sign-in address** |
//! | `SubmitSignInAddress` | method | `(s id, s address) → s` | own | [`types::PastedAddress`]: go on with a sign-in from the address the browser of another device ended at |
//! | `ReadClientFile` | method | `(h file) → a{sv}` | own | [`types::ClientDraft`]: read the file of a client made at Google; the client is kept for this connection |
//! | `CheckClient` | method | `(s client_id, h secret) → a{sv}` | own | [`types::ClientCheck`]: the same for a client as it was typed, its secret read from the descriptor to its end; an empty one checks the ID alone |
//! | `UseClientOf` | method | `(s account) → a{sv}` | own | [`types::ClientDraft`]: keep the client a Google account has, for another account |
//! | `DropClient` | method | `(s draft) → ()` | own | forget a client kept for this connection |
//! | `BeginSignInWithClient` | method | `(s provider, s draft) → s id` | own | add an account with the user's own client; the draft goes once the sign-in succeeded |
//! | `SetClient` | method | `(s account, s draft) → s id` | own | give an account another client, or its client another secret; ends with `succeeded`, or with `saved` when only the secret is new |
//! | `GooglePage` | method | `(s account, s draft, s page) → s` | own | the address of a [`types::GooglePage`]; account and draft (either may be empty) name the project |
//! | `ReauthenticateAccount` | method | `(s account) → s id` | own | sign an account in again, as the same account only |
//! | `ReauthenticateWithDeviceCode` | method | `(s account, s client_id) → s id` | own | sign an account in again with such a code, as the same account only; `client_id` empty for the one it has |
//! | `SetClientId` | method | `(s account, s client_id) → s id` | own | sign in again with another client id (empty: built-in); kept only when it succeeds |
//! | `RenameAccount` | method | `(s account, s name) → s` | own | [`types::RenameResult`] |
//! | `SignOut` | method | `(s account, s when_store_unreachable) → s id` | own | `refuse` or `defer` ([`types::WhenStoreUnreachable`]) |
//! | `CancelSignOut` | method | `(s id) → ()` | own | stop a sign-out while its sign-in is not deleted yet |
//! | `ReportView` | method | `(s account, s page, b focused) → ()` | own | what the window shows ([`types::Page`]); `account` empty for none |
//! | `FolderTreeStatus` | method | `(s account) → a{sv}` | any | [`types::FolderTreeStatus`]: how far the folder tree can be trusted, no names |
//! | `FolderTreeSummary` | method | `(s account) → a{sv}` | own | [`types::FolderTreeSummary`]: folders, files and bytes, and what of them is kept |
//! | `ListRemoteFolders` | method | `(s account, s folder, s after_name, s after_id, u limit) → a{sv}` | own | [`types::RemoteFolderPage`]: a folder (empty: the top level) and up to 500 of its subfolders, after the one named; without `contents` when the sizes take long |
//! | `FindRemoteFolder` | method | `(s account, as path) → a{sv}` | own | [`types::FoundFolder`]: the folder at a path a person typed |
//! | `ListUnusableItems` | method | `(s account, s after_id, u limit) → a{sv}` | own | [`types::UnusableItemPage`]: what has no place in the tree, and why |
//! | `Selection` | method | `(s account) → a{sv}` | own | [`types::Selection`]: the excluded folders' ids |
//! | `SetSelection` | method | `(s account, as excluded) → ()` | own | replace them at once, at most 10,000, all or none; `HasSyncRoot` once the account has a sync folder: `ApplySelection` changes them there |
//! | `ListRemoteOthers` | method | `(s account, s folder, s after_name, s after_id, u limit) → a{sv}` | own | [`types::RemoteOtherPage`]: what of a folder has no check box or cannot come down as it is, up to 500, after the one named |
//! | `PreviewSelection` | method | `(s account, as excluded, as include, s check_token) → a{sv}` | own | [`types::SelectionPreview`]: what a choice of folders would do; `include` as for `ApplySelection`, the token only for an account without a sync folder, and may be empty |
//! | `ApplySelection` | method | `(s account, as excluded, as include, u grace) → a{sv}` | own | [`types::SelectionAnswer`]: replace the excluded folders, all or none, after `grace` seconds (0: at once, at most 60). `include`: folders at and below which nothing stays excluded. An excluded folder below another is passed over. It takes the place of this connection's choice for the account that still waits |
//! | `PendingSelection` | method | `(s account) → a{sv}` | own | [`types::PendingSelection`]: this connection's choice that still waits |
//! | `HoldPendingChange`, `ReleasePendingChange` | method | `(s id) → ()` | own | stop the time of a change that waits, and let it go on; it is made 60 seconds after it was asked for at the latest |
//! | `CommitPendingChange` | method | `(s id) → ()` | own | make a change that waits now; the answer comes when it is made, or is the error it failed with |
//! | `CancelPendingChange` | method | `(s id) → ()` | own | take a change that waits back |
//! | `DismissTreeNotice` | method | `(s account) → ()` | own | the user has seen `FolderTreeStatus`' `notice` |
//! | `ProposedSyncRoot` | method | `(s account) → s` | own | the path proposed for the sync folder |
//! | `CheckSyncRoot` | method | `(s account, s path) → a{sv}` | own | [`types::FolderCheck`]: whether a folder can be the sync folder, with a `check_token`; when a setup has to be finished again, also which folders of the drive are not in it |
//! | `FinishSetup` | method | `(s account, s check_token, as excluded) → a{sv}` | own | [`types::SetupAnswer`]: make the checked folder the sync folder and start syncing, both ways: the user was told that |
//! | `LocateSyncRoot` | method | `(s account, s path) → a{sv}` | own | [`types::FolderCheck`]: the sync folder found again (`same`, and it goes on), or another |
//! | `UseSyncRoot` | method | `(s account, s check_token) → a{sv}` | own | [`types::SetupAnswer`]: sync with the checked folder in place of the account's, as a merge |
//! | `DownloadAgain` | method | `(s account) → a{sv}` | own | [`types::SetupAnswer`]: download everything again into a folder that is gone or was emptied |
//! | `ContinueWithFolder` | method | `(s account, t files, b more) → a{sv}` | own | [`types::SetupAnswer`]: go on with a folder that lost only its marker, and holds the number of files `LocateSyncRoot` told the user, with its `more` when the user agreed to files that were not counted; with anything else nothing is done (`changed`). The number is no proof that they are the same files |
//! | `PrepareAdoptDrive` | method | `(s account) → a{sv}` | own | [`types::DriveAdoption`]: what syncing with the drive that replaced the account's means |
//! | `AdoptReplacedDrive` | method | `(s account, s drive_token) → s` | own | [`types::AdoptResult`]: sync with that drive, as a merge |
//! | `AdoptDriveInFolder` | method | `(s account, s check_token) → a{sv}` | own | [`types::SetupAnswer`]: sync with that drive in the folder that was checked, for when the account's own is not where it was; also a merge |
//! | `SyncBothWays` | method | `(s account) → ()` | own | the user agreed that changes made here reach the drive, for an account that only downloaded; a merge first |
//! | `SyncRootStatus` | method | `(s account) → a{sv}` | any | [`types::SyncRootStatus`]: free space, the trash, and whether changes go both ways |
//! | `SyncProgress` | method | `(s account) → a{sv}` | any | [`types::SyncProgress`]: what syncs right now |
//! | `Activity` | method | `(s account, t before, u limit) → a{sv}` | any | [`types::ActivityPage`]: what was done, the newest first, before that entry (0: from the newest) |
//! | `SyncIssues` | method | `(s account) → a{sv}` | any | [`types::SyncIssues`]: what does not sync, counted by group, no names, and whether that is known |
//! | `SyncIssueItems` | method | `(s account, s group, s section, s after_id, u limit) → a{sv}` | own | [`types::IssuePage`]: the files of one group |
//! | `RetrySyncIssues` | method | `(s account, s group) → ()` | any | try a group again in the next sync; `NotSyncing` while nothing syncs the account |
//! | `DismissSyncIssues` | method | `(s account, s group) → ()` | own | the user has seen a group's news |
//! | `DismissTrashNotices` | method | `(s account, x until) → ()` | own | the user has read of the files changed as they went to the trash, up to the newest `since` shown; later ones stay |
//! | `DismissNotices` | method | `(s account, s group, x until) → ()` | own | the same for any group that is a notice ([`types::IssueGroup::is_notice`]) |
//! | `AnswerDeletedLinks` | method | `(s account, as items, s answer) → u` | own | a [`types::LinkAnswer`] for the documents with these ids, whose links were deleted here; how many of them `link_deleted` showed: it holds for no others, so 0 says that none of them waits; `NotSyncing` when nobody could take the answer, as while the account is paused |
//! | `RestoreDocuments` | method | `(s account, as items) → u` | own | take the documents with these ids out of the trash on Google Drive; how many of them `link_in_trash` showed, and `NotSyncing`, as for `AnswerDeletedLinks`; `OnlyDownloads` for an account that changes nothing there |
//! | `WebPage` | method | `(s account, s item) → s` | own | the address where an item of `SyncIssueItems` is seen on Google Drive, or its folder where its name is the matter; the drive's trash when empty |
//! | `Conflicts` | method | `(s account, t before, u limit) → a{sv}` | own | [`types::ConflictPage`]: the files that changed in two places and are not marked as reviewed, the newest first, before that one (0: from the newest); go on with its `next` until there is none |
//! | `KeepConflictVersion` | method | `(s account, t conflict, s generation, s keep, u grace) → a{sv}` | own | [`types::ConflictAnswer`]: keep one [`types::KeptVersion`] of a conflict alone, after `grace` seconds (0: at once, at most 60). `generation` is the conflict's as it was shown: with another one nothing is done, now and when the seconds are over. It takes the place of what this connection wanted of the same conflict and still waits |
//! | `ReviewConflict` | method | `(s account, t conflict, u grace) → a{sv}` | own | [`types::ConflictAnswer`]: keep both versions of a conflict; no file is touched, and a version that was to be kept alone is not any more unless that was begun |
//! | `ReviewConflicts` | method | `(s account, at conflicts, u grace) → a{sv}` | own | [`types::ConflictAnswer`]: the same for all of these, the ones that were shown; at most [`types::CONFLICTS_MAX`] |
//! | `SafetyStops` | method | `(s account) → aa{sv}` | any | [`types::SafetyStop`] for each decision that waits, in the order to look at them, and one that is answered until that is carried out |
//! | `SafetyStopFiles` | method | `(s account, s stop, u offset, u limit, s sort) → a{sv}` | own | [`types::StopFilePage`], sorted by [`types::StopSort`] |
//! | `ResolveSafetyStop` | method | `(s account, s stop, s choice) → s` | own | [`types::StopAnswer`] to a [`types::StopChoice`], for exactly the stop's files |
//! | `Pause`, `Resume` | method | `(s account) → ()` | any | stop syncing, over restarts too, and go on |
//! | `SyncAnyway` | method | `(s account) → ()` | any | let large files go on a metered network until all are done or the network is not known to be metered |
//! | `Settings` | method | `() → a{sv}` | any | [`types::Settings`]: what holds for the whole of Asya Drive |
//! | `SetStartAtLogin` | method | `(b on) → a{sv}` | any | [`types::StartAtLogin`]; `asking` after a moment, and the answer then comes as `SettingsChanged` |
//! | `SetShowTray` | method | `(b shown) → ()` | any | show the tray icon or not |
//! | `SetAppearance` | method | `(s appearance) → ()` | any | [`types::Appearance`], kept for the window |
//! | `SetPauseOnMetered` | method | `(b on) → ()` | any | whether large files wait on a metered network |
//! | `TakeRequestedPage` | method | `() → a{sv}` | own | [`types::RequestedPage`]: what a notification or the tray wants shown; it is given once |
//! | `PrepareDiagnostics` | method | `(b include_names) → a{sv}` | own | [`types::DiagnosticsPreview`]: the texts "Save diagnostics" would save, kept for this connection |
//! | `SaveDiagnostics` | method | `(s id, h file) → ()` | own | write the archive of that report into a regular file, in place of what it holds; `UnknownCheck` when it is not kept any more |
//! | `Quit` | method | `() → ()` | own | stop the daemon after `Quitting`, until it is started again |
//! | `BeforeRemoval` | method | `() → a{sv}` | own | [`types::Removal`]: which folders become ordinary ones before the programs are removed, and how many files in them are online only; nothing changes |
//! | `MakeReadyForRemoval` | method | `(t online_only) → a{sv}` | own | [`types::Removal`]: do that and end the daemon, unless more than `online_only` files are online only; accounts and sign-ins stay |
//! | `CheckNewVersion` | method | `() → a{sv}` | own | [`types::NewVersion`]: ask GitHub whether there is a newer version, which nothing else ever does; at most 15 seconds, and another call meanwhile gets the same answer |
//! | `CancelNewVersion` | method | `() → ()` | own | end that: it then answers `cancelled` |
//! | `FinishSetupAs` | method | `(s account, s check_token, as excluded, s files) → a{sv}` | own | [`types::SetupAnswer`]: as `FinishSetup`, with a [`types::FilesMode`]; the token may be empty with `when_opened` where the system chooses the folder (macOS) |
//! | `FilesHere` | method | `(s account) → a{sv}` | any | [`types::FilesHere`]: how the files are kept, and how much of them is on this computer, no names |
//! | `ChangeFiles` | method | `(s account, s files, b free_up) → a{sv}` | own | [`types::ChangeFilesAnswer`]: keep them in the other way; `when_opened` while it changes to `everything` stops that |
//! | `PlaceForFiles` | method | `(s account, s folder) → a{sv}` | own | [`types::FolderCheck`]: where the files can go when everything is to be kept, where the system chose their folder (macOS): in a new folder in `folder`, or when that is empty the place that is proposed; nothing changes |
//! | `KeepEverythingIn` | method | `(s account, s path) → a{sv}` | own | [`types::ChangeFilesAnswer`]: as `ChangeFiles` with `everything`, into a folder at the path `PlaceForFiles` gave |
//! | `ListAlwaysKept` | method | `(s account, s after, u limit) → a{sv}` | own | [`types::AlwaysKeptPage`]: what is always kept, after that path (empty: from the first) |
//! | `SetAlwaysKept` | method | `(s account, s paths_are, aay paths, b kept, u grace, s tell) → a{sv}` | own | [`types::FilesAnswer`]: always keep these, or after `grace` seconds no longer. The three about paths have the same rules: [`types::PathsAre`], at least one path, [`types::check_paths`]; the account may be empty with `local`, and is then that of each path; [`types::TellBy`] says where the result goes, and with `notification` nothing waits |
//! | `FreeUpSpace` | method | `(s account, s paths_are, aay paths, u grace, s tell) → a{sv}` | own | [`types::FilesAnswer`]: free the space of these, after `grace` seconds; with an account, `answer` and no path, of everything that isn't always kept. With `answer` the account has to be said |
//! | `DownloadNow` | method | `(s account, s paths_are, aay paths, s tell) → a{sv}` | own | [`types::FilesAnswer`]: download these once |
//! | `FreedUp` | method | `(s account, s change) → a{sv}` | own | [`types::FreedUp`]: how a freeing of this connection's ended, or how far it is |
//! | `StopFetch` | method | `(s account, t fetch) → ()` | own | stop a download that runs because its file was opened ([`types::Transfer::fetch`]); one that has ended is no error |
//! | `FilesNotOpened` | method | `(s account) → a{sv}` | own | [`types::FilesNotOpened`]: the files that could not be opened |
//! | `DismissFilesNotOpened` | method | `(s account) → ()` | own | the user has read of them |
//! | `ListLibraries` | method | `() → aa{sv}` | any | [`types::LibrarySummary`] per SharePoint library, in the order added |
//! | `LibraryDetails` | method | `(s library) → a{sv}` | own | [`types::LibraryDetails`]: its address, its organisation, whether changes can reach it and why not |
//! | `SitesAccess` | method | `(s account, b again) → a{sv}` | own | [`types::SitesAccessAnswer`]: whether the account may look for sites; `again` asks Microsoft also when it refused a moment ago |
//! | `BeginPermission` | method | `(s account, s permission) → s id` | own | sign an account in again for one [`types::Permission`] more, as the same account only; the sign-in of before stays until that succeeded |
//! | `FindSites` | method | `(s account, s words, s next) → a{sv}` | own | [`types::SitePage`]: the sites that match the words, or without any those the user follows; `next` (empty: from the first) is that of the page before, given to this connection. A new question ends the one before (`replaced`) |
//! | `SiteLibraries` | method | `(s account, s site, s next) → a{sv}` | own | [`types::SiteLibraryPage`]: the libraries of a site; `next` as for `FindSites`; needs no permission of its own |
//! | `LookAtAddress` | method | `(s account, s address) → a{sv}` | own | [`types::AddressAnswer`]: where a pasted address leads, with the folder in the library; it is neither kept nor logged |
//! | `LibraryShortcuts` | method | `(s account) → a{sv}` | own | [`types::LibraryShortcuts`]: the shortcuts in the account's own drive that lead into a library |
//! | `AddLibrary` | method | `(s account, s drive, s folder, s folder_name) → a{sv}` | own | [`types::AddLibraryAnswer`]: add a library, whose setup is to be finished; `folder` (may be empty, with its name) alone starts checked there |
//! | `StopLibrary` | method | `(s library) → ()` | own | end syncing a library, or its unfinished setup; every file stays but those that are online only, and nothing changes on the site |
//! | `CancelLibrary` | method | `(s library) → b` | own | the same for a library whose setup is not finished; one that is set up by now stays. Whether it ended |
//! | `TryWritingAgain` | method | `(s library) → ()` | own | count a library that took no changes as one that does, until an upload says otherwise |
//! | `DismissReadOnly` | method | `(s library) → ()` | own | the user has read that the library takes no changes (`LibraryDetails`' `read_only_news`) |
//! | `OpenSyncRoot` | method | `(s account, s activation_token) → s` | any | [`types::ShowResult`]: open the sync folder in the file manager |
//! | `ShowInFolder` | method | `(s account, s path, s activation_token) → s` | any | [`types::ShowResult`]: show something in the sync folder there; it is never opened |
//! | `AccountsChanged` | signal, to all | `()` | | the list of accounts or that of libraries changed: read `ListAccounts` and `ListLibraries` again |
//! | `AccountChanged` | signal, to all | `(s account)` | | an account's status, storage, details, safety stops, or its folder's disk and trash changed |
//! | `FolderTreeChanged` | signal, to all | `(s account)` | | the tree, its status or the excluded folders changed; at most about once a second while a drive is listed; also when sizes that took long are there. One that comes during `ListRemoteFolders` means: ask again after the reply |
//! | `SyncProgressChanged` | signal, to all | `(s account)` | | `SyncProgress` changed; at most twice a second, as the two below |
//! | `ActivityChanged` | signal, to all | `(s account)` | | something was done |
//! | `SyncIssuesChanged` | signal, to all | `(s account)` | | the files that do not sync changed |
//! | `ConflictsChanged` | signal, to all | `(s account)` | | something of what `Conflicts` gives changed, a generation included; at most twice a second from syncing |
//! | `FilesHereChanged` | signal, to all | `(s account)` | | something of what `FilesHere`, `ListAlwaysKept` and `FilesNotOpened` give changed, or where a file is; at most once a second. The add-ons of the file managers listen to it |
//! | `SettingsChanged` | signal, to all | `()` | | read `Settings` again |
//! | `PageRequested` | signal, to all | `()` | | an open window takes the page with `TakeRequestedPage`; it also asks once when it starts |
//! | `Quitting` | signal, to all | `()` | | the user quit Asya Drive: the window closes too |
//! | `SignInProgress` | signal, to the caller only | `(s id, s step, a{sv} data)` | | [`types::SignInStep`] |
//! | `SignOutProgress` | signal, to the caller only | `(s id, s step, a{sv} data)` | | [`types::SignOutStep`] |
//! | `PendingChangeFinished` | signal, to the caller only | `(s id, a{sv} outcome)` | | [`types::ChangeOutcome`]: how a change that waited ended |
//!
//! # SharePoint libraries
//!
//! A library has an id like an account's, and **every member that takes an `account` takes it**, but for those about
//! the sign-in, the storage and the name, which refuse it with `InvalidArgument`. The signals carry it in the same place. `ListAccounts` never
//! lists one, so a client that knows nothing of libraries takes none for an account (ARCHITECTURE §4).
//!
//! # Progress signals, ids and errors
//!
//! Progress signals are sent with the destination set to the connection that started the
//! operation (a unicast signal): they carry e-mail addresses and Microsoft's messages, which are
//! own-only. A client subscribes to them before it starts the operation. Ids are 32 hexadecimal
//! digits ([`types::is_id`]); an operation id belongs to the connection that got it.
//!
//! The daemon's errors ([`DaemonError`]): `NotAllowed`, `UnknownAccount`, `UnknownSignIn`,
//! `UnknownClient`, `UnknownSignOut`, `InvalidArgument`, `Busy`, `TooManyAccounts`, `TooManySignIns`,
//! `UnknownFolder`, `TreeNotReady`, `NoSyncRoot`, `HasSyncRoot`, `UnknownCheck`, `UnknownStop`,
//! `UnknownChange`, `NotReplaced`, `NotSyncing`, `OnlyDownloads`, `NotSupported`, `Failed`, all under
//! [`ERROR_PREFIX`]. A daemon older than files on demand, or than libraries, answers their calls with `UnknownMethod`;
//! the client makes both that and `NotSupported` [`Error::NotSupported`].
//!
//! The interface carries names, states and progress, never tokens, pre-authenticated URLs or
//! file contents. Every argument a method receives is untrusted input: ids are checked for their
//! shape, choices parsed, texts bounded before the core sees them.
//!
//! # Error names
//!
//! The daemon's own errors are named under [`ERROR_PREFIX`] (`io.github.dogusp.AsyaDrive.Error.*`),
//! never `org.freedesktop.DBus.Error.*`: zbus keeps only the name of an
//! `org.freedesktop.DBus.Error.*` reply, not who sent it, so the client tells the bus's answers
//! from the daemon's by name alone ([`Error`] lists how). The only
//! `org.freedesktop.DBus.Error.*` answers the daemon gives are those its object server gives to a
//! call it does not understand (`UnknownMethod`, `UnknownProperty`, `InvalidArgs`…), which the
//! client counts as the daemon's. The server's tests check every way the interface can fail.
//!
//! # Windows and macOS
//!
//! There is no bus there. The same messages go straight from a client to the daemon, through a named pipe or a
//! socket (`Place`), and what the bus says here is asked of the system: which program is at the other end. A
//! [`Route`] is the way to the daemon on each system, [`Registration`] what the daemon serves on.
//!
//! # Owning the name is the lock
//!
//! One daemon runs per user session: [`serve`] asks the bus for [`BUS_NAME`] without queueing and
//! without allowing replacement, so a second daemon gets [`Error::AlreadyRunning`] and no other
//! program can take the name away while the daemon holds it.

mod caller;
mod client;
#[cfg(not(target_os = "linux"))]
mod direct;
mod error;
mod files;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
mod server;
#[cfg(feature = "test-support")]
pub mod testing;
pub mod types;
#[cfg(windows)]
mod windows;

#[cfg(not(target_os = "linux"))]
use direct as sys;
#[cfg(target_os = "linux")]
use linux as sys;

pub use caller::{Admitted, OWN_PROGRAMS};
pub use client::{
    Activation, CONNECT_TIMEOUT, DaemonClient, DaemonProxy, Signals, Started, connect, connect_on,
};
#[cfg(all(
    not(target_os = "linux"),
    debug_assertions,
    feature = "dev-unchecked-daemon"
))]
pub use direct::bus::PLACE_VARIABLE;
#[cfg(not(target_os = "linux"))]
pub use direct::{
    DAEMON_PROGRAM, Place,
    window::{FirstWindow, NotShown, show_first_window},
};
pub use error::{DaemonError, Error};
pub use files::{BorrowedFile, OwnedFile, lend};
pub use server::{About, Backend, BoxFuture, DaemonInterface, Event, NamedFiles, emit};
#[cfg(target_os = "linux")]
pub use sys::appimage::{NotOffered, offer_services, withdraw_services};
#[cfg(target_os = "linux")]
pub use sys::handshake::{HANDSHAKE_INTERFACE, Handshake, HandshakeError, KeyPlace, Recognise};
#[cfg(target_os = "linux")]
pub use sys::owner::{FileDistrust, SYSTEM_UNIT_FOLDERS, SystemBus, UNIT, UnitFiles};
pub use sys::{
    bus::{OwnerStream, Route, open_route, start_daemon, watch_owner},
    caller::{CallerPolicy, Refusal},
    owner::{CheckedOwner, DEVELOPMENT_VARIABLE, OwnerCheck, OwnerError, Verification},
    serve::{Registration, serve},
};

/// The prefix of the names of the daemon's own D-Bus errors; see "Error names" above.
pub const ERROR_PREFIX: &str = "io.github.dogusp.AsyaDrive.Error.";

/// The daemon's answer to a call only our own window and CLI may make, from a caller it does not
/// take for ours (DESIGN §4.5): [`Error::NotAllowed`] on the client side.
pub const NOT_ALLOWED: &str = "io.github.dogusp.AsyaDrive.Error.NotAllowed";

/// The well-known bus name the daemon owns on the session bus.
///
/// The window's application id, `io.github.dogusp.AsyaDrive`, is a different name: it belongs to
/// the window, which uses it to stay single-instance.
pub const BUS_NAME: &str = "io.github.dogusp.AsyaDrive.Daemon";

/// The object path at which the daemon serves [`INTERFACE`].
pub const OBJECT_PATH: &str = "/io/github/dogusp/AsyaDrive/Daemon";

/// The name of the daemon's D-Bus interface. The trailing `1` is its major version: a change
/// that breaks existing clients gets a new interface name, `Daemon2`, served alongside.
pub const INTERFACE: &str = "io.github.dogusp.AsyaDrive.Daemon1";
