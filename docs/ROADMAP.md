# Roadmap

Asya Drive is an app for Linux, Windows and macOS (ARCHITECTURE §1; the owner, 2026-12-29). Each
milestone ends with something that runs. A milestone is done when it works on Linux, on GNOME and KDE
Plasma at least, its tests pass in CI, and this file says so. The first release waits for W1 to W5.

## Phase 1: OneDrive and Google Drive, a synced folder

The first release has both (the owner, 2026-12-29). OneDrive's two-way sync comes first, so that the
engine proves itself on one service; Google Drive then uses the same engine and planner.

| # | Milestone | Done when |
| --- | --- | --- |
| M0 | **Skeleton** (done 2026-12-15) | Cargo workspace builds; `asya-drived` owns its D-Bus name and is started by D-Bus activation or by hand; `asya-drive` opens a Qt Quick window through `cxx-qt` and shows the daemon's version over D-Bus; CI runs fmt, clippy and tests |
| M1 | **Sign-in** | add and remove OneDrive accounts (personal, work, school); refresh token in the Secret Service; quota shown; the window is a single instance (it owns `io.github.dogusp.AsyaDrive`) and remembers its size and maximised state (DESIGN §4.1); the window and CLI check who owns the daemon's name before sending anything (ARCHITECTURE §4) |
| M2 | **Folder tree** (built 2026-12-22, waiting for live tests) | the account's remote folders read from Graph, kept in the state database and served over the daemon's D-Bus interface as the tree selective sync will use; `asya-drive-cli folders` prints it; QuickXorHash implemented and tested; live tests against the test accounts passed. No file browser in the app: browsing files is the file manager's job |
| M3 | **Download sync** | one-way: the remote tree mirrored into a local folder, with the state database, atomic writes and resume after a restart |
| M4 | **Two-way sync** | local changes watched (inotify, with scans behind it) and uploaded (upload sessions for large files); renames and moves on both sides; deletes to recycle bin and trash; conflicts keep both; the safety limits; names Linux allows and OneDrive does not reported |
| M5 | **Selective sync** | choose which folders come down; unchecking one removes the local copy (to the trash) and stops syncing it |
| M6 | **Background** | the daemon starts with the session (systemd user unit, Background portal), the tray icon where the desktop has one, pause and resume, notifications when needed, metered network and sleep handled; the CLI with device code sign-in for sessions without a desktop; "Save diagnostics" |
| G1 | **Google sign-in** | add and remove Google accounts with the user's own client id, explained step by step in the window and the CLI; refresh token in the Secret Service; quota shown |
| G2 | **Google Drive, reading** | Drive API v3 as a second `Remote`: the drive's tree through `changes`, downloads with resume and MD5; Google Docs, Sheets and Slides as link files; live tests against a Google test account |
| G3 | **Google Drive, two-way** | uploads with resumable sessions, renames, moves, the drive's trash; files of the same name in one folder and items with several parents handled without losing one; accounts of both services side by side |
| W1 | **Windows and macOS: it builds** (planned 2026-12-29, ARCHITECTURE §8; begun 2026-12-30: `auth`, the CLI, `core`, the daemon, `engine`, `gdrive`, `ipc`, `local`, `log`, `onedrive`, `portable`, `secrets`, `state`, `sync` and `watch` compile and have their tests there, which `ports.yml` runs; of `desktop` the browser, the file manager, the question for a trash, the system's description, the network, sleep, starting at login, the notifications, the tray and the window; the window's program compiles on Windows and was opened on a real one with a made-up daemon (Windows Server 2025, 2026-12-30: one window, its own folder, the folder dialog, light and dark), and on a Mac it was not compiled yet: `ports.yml` does it. Of the daemon's program there only `--help` and `--version` have run, and its service within a test; both programs together have not. That a typed secret stays hidden in Windows' terminal was never seen. Never tried: that Windows' shell really opens the browser and the Explorer, for the tests stop before it; a real sleep on either system, which the tests only play; a notification on the screen and the click on it, which need the packages of W5; the tray's icon and its menu as the user sees them; logging out of a Mac while the daemon runs; and the questions of the Mac's keychain, for its test has a keychain of its own that never asks; and the Mac's Trash without access to the whole disk (ARCHITECTURE §8). To do in the engine: `.DS_Store`, `Icon` and `desktop.ini` change without the user and belong to one computer. The words for a name that is too long or has a `/` speak of Linux until W3. Once, on 2026-12-30, the test `a_notification_is_not_repeated_by_a_restart` waited ten seconds in vain while 36 test programs ran at the same time; it passed before and after, and why is not known) | every crate compiles there, with what is Linux's own behind an interface; CI builds and tests all three systems |
| W2 | **Windows and macOS: files** (not begun) | reading, identity, atomic writes, trash, names, watching, the marker; the engine's simulation and the planted faults pass on NTFS and APFS |
| W3 | **Windows and macOS: background** (not begun) | the window and the CLI reach the daemon, check who it is, and nobody else can; keys in the system's own store; start at login, tray or menu bar, notifications, sleep, metered network |
| W4 | **Windows and macOS: the window** (begun 2026-12-30: opened on Windows; the texts still speak of Linux, the title bar has no snap layouts and no Mac buttons) | every screen used there with made-up accounts, light and dark, mouse and keyboard, screen reader |
| W5 | **Windows and macOS: packages** (not begun) | `.exe` and `.dmg`, installed, started, used and removed: Windows in a virtual machine of its own, macOS in CI |
| R1 | **Release 0.1** | Flatpak on Flathub, .rpm and .deb, `.exe` and `.dmg`; a guide to what is and is not safe yet |

**G1, in progress; not built.** What every sign-in shares is now `crates/auth` (2026-12-29), moved out
of `crates/onedrive` with its tests; `crates/onedrive` keeps what is Microsoft's and its interface. How
Google's sign-in works is decided and written down with its sources (ARCHITECTURE §5, "Google
sign-in"). Written since, in `crates/gdrive` and `crates/secrets` (2026-12-29): the sign-in with the
user's own client id and secret, in the browser and with a pasted address; the session that refreshes
and stops; an error for each of Google's refusals that the user can do something about; the client secret in the
Secret Service, in one item with its client id and the refresh token; the live tests (`crates/gdrive/tests/live.rs`), which
sign in for themselves. The steps for making a client in Google's console are in ARCHITECTURE §5 ("The
user's own client id"). Written too, not built (2026-12-29; ARCHITECTURE §4, "Google accounts in the
core"): accounts of both providers side by side in the core and over D-Bus, their folder tree and storage, and
in the CLI `add` and `sign-in` with the guide and the pasted address. A Google account also syncs (2026-12-29,
written, not built yet): the folder, both ways, everything of DESIGN §18.8 over D-Bus and in
`asya-drive-cli` (`issues`, `documents`, `web-page`), and the daemon offers Google Drive now. Tests run the core
with a fake Google over a setup, renamed, deleted and restored documents, lost answers and restarts, with an
account at OneDrive beside it, and over files that left My Drive or went to its trash unseen, an ended sign-in,
another drive, notifications over a restart and a crash after an answer (`google_troubles.rs`). Still to come: the full review of that part, the live tests' run
against a Google test account, which also settles whether Google takes the token requests without the
client secret.

**G2, begun: the client's reading side** (2026-12-29, not built; then waiting for live tests;
ARCHITECTURE §5, "Google Drive, Drive API v3"): `crates/gdrive` reads the account, its quota and the
whole drive with the changes after it as one sequence, one item with proof when it is gone, and
fetches content with resume, checked by MD5; the link files of Google's documents are defined. Its
tokens come through a small interface that G1 fills. Unit and property tests, a fake Drive, recorded
answers (written from Google's reference, to be compared with real ones), a fuzz target and live
tests are written. The engine's and the state database's side (hash type, items in several folders, items
outside My Drive, equal names, link files) is written too (M4, "the engine syncs both ways"); still to
come: the core's.

**G3, begun: the client's writing side** (2026-12-29, not built; then waiting for live tests; ARCHITECTURE
§5, as above): folders and files under ids fetched beforehand, uploads in one request or a session
that goes on after a restart, renames, moves, times, the trash and back. Each writes only over what
was known; Google has no conditional requests, and ARCHITECTURE says what race remains. The
planner and the engine on it are written (as above), with a word to the user when a change was
overtaken, and with the five duties ARCHITECTURE §5 lists for a folder in the trash, without which one
could take a file along unseen.

**M0, done 2026-12-15.** CI is green on Debian 13 (Qt 6.8) and Fedora 45 (Qt 6.12). The window ran on
KDE Plasma 6.8 (Wayland and X11, the owner's machine) and, through `tools/desktop-tests`, on GNOME
Shell 51 and KWin 6.8 with real key events, light and dark, plus systemd with dbus-broker
(activation through the unit, failed start, restart rules). On the owner's own Plasma 6.8 session
the open window followed a live light/dark switch and a change of the general font size (the
container's portal cannot show either). Still to check by hand, none of which holds M0: a screen
reader (Orca) on the connection pages, and X11 on GNOME.

**M1, in progress; waiting for live tests.** The provider half is built (2026-12-15):
`crates/onedrive` signs in with PKCE through the browser and a loopback listener and with a device
code, refreshes and rotates tokens, and reads the account's canonical identity and quota
(ARCHITECTURE §5, "The sign-in code"); its unit, property and fake-server tests pass and its two
fuzz targets ran. The code review's and the security review's findings are fixed, each with a
regression test (2026-12-15; ARCHITECTURE §5 notes each correction). Its live tests
(`crates/onedrive/tests/live.rs`) are written and wait for the test accounts; they also have to
confirm what `/me/drive` answers for a work user without a OneDrive. M1 is not done before they
pass, the daemon, the window and the Secret Service store are wired, and the app ran on GNOME and
KDE Plasma.

The owner check is built (2026-12-15): the window checks with systemd that the owner of the
daemon's name is the installed `asya-drived.service` before it sends anything, sends every call to
that checked owner only, checks again when the owner changes, and shows DESIGN §4.5's "Not our
service" page with the reason when the check fails (ARCHITECTURE §4, "Trusting the name's
owner"). Tested with unit, property and private-bus tests against a fake systemd, and in the
systemd container against the real one (35 checks: the packaged unit passes; a daemon started by
hand, a transient unit, a user's drop-in, a user's copy of the unit, a process moved into the
unit's cgroup and a user manager the system's systemd does not vouch for are refused). Both
reviews' findings are fixed, each with a regression test. Still to come
in M1: the dialog for calls the daemon refuses with `NotAllowed`; the
daemon's own checks of its callers are built (below); the Flatpak handshake comes with the
Flatpak.

The platform half is built (2026-12-15): `crates/secrets` keeps refresh tokens in the Secret
Service only, over an encrypted session, and tells the daemon apart every state DESIGN shows (no
store, no keyring, locked, unlock dismissed, timed out); `crates/desktop` opens the sign-in address
through the OpenURI portal, or `xdg-open` when no portal answers (ARCHITECTURE §4, §8). Tested
against real GNOME Keyring (48.0 on Debian 13, 51.1 on Fedora 45), a fake Secret Service for what
GNOME Keyring cannot show, and the real portal under GNOME Shell and KWin; both reviews' findings
are fixed. KWallet and KeePassXC are still to be tried by hand.

The daemon half is built (2026-12-15, reviewed; waiting for live tests): the daemon runs the
core (`crates/core`) behind the M1 interface (ARCHITECTURE §4, "The interface in M1"): accounts
kept in `$XDG_STATE_HOME/asya-drive/accounts.json` (never a token), sign-in with the store made
ready first and every failure mapped to DESIGN §7.3's codes, signing in again as the same account
only, each account's identity checked before its token is used, rotated tokens stored per account,
the storage refreshed as DESIGN §5.5 says, sign-out with `refuse` and `defer` and a deletion queue
that survives restarts; and the daemon's own checks of its callers (own-only calls refused with
`NotAllowed` for other programs). Tested with unit and property tests, crash tests of the account
file, integration tests against a real GNOME Keyring and a fake Microsoft on private buses, and in
the systemd container (39 checks: under the unit's sandbox the core answers, reaches the Secret
Service and refuses `BeginSignIn` from `busctl`). The code and security reviews' findings are
fixed, each with a test (2026-12-15): a keyring that is not open is never taken for one without
the sign-in, every answer that ends a session signs the account out with its own reason, work the
user did not start never prompts, a rotated token is stored only after its session's identity
check, sign-out cannot race a rotation or a sign-in again, the account file refuses unknown
fields and keeps what it drops, a newer account file exits with status 4 (not restarted), and
`CheckNow` cannot make the daemon ask Microsoft or the store in a loop. A second review's
findings are fixed too, each with a test (2026-12-22, ARCHITECTURE §4 and §8): a sign-out that
finds nothing keeps the deletion queued, one undeletable sign-in holds up no other, several
changes of client id cut short lose none of the ids, files set aside are few and kept a month, and
the window can ask for an account's problem (`AccountProblem`). A third review's too (2026-12-22):
a store's prompt accepted after the sign-out leaves no sign-in behind, no queued deletion ends by
age or clock, the user's own work never waits behind a background prompt, error details are
tidied wherever they are built, and the call that starts the daemon is never lost on a busy
machine. Still to come in M1: the window's pages on this
interface, the live tests against the test accounts, and the app on GNOME and KDE Plasma.

**M2, built, waiting for live tests.** QuickXorHash is implemented and tested (2026-12-15, ARCHITECTURE §5):
`crates/onedrive` hashes content in pieces of any size and files through a bounded buffer, and
reads and writes Graph's `quickXorHash` text. It agrees with a port of Microsoft's reference C#,
a naive bit-by-bit implementation and rclone's 70 published vectors; our own vectors (around the
20-byte width and the 160-byte period, 1 MiB, and a 5 GiB stream whose length passes 32 bits) are
pinned from the two slow implementations; property tests and the `quickxor` fuzz target split
the content every way. In a release build on the owner's machine it hashes about 30 GB/s from
memory and 14 to 23 GB/s from a file in the page cache, so reading the file, not the hash, sets
the pace. Still to check live: Graph's `quickXorHash` for files on the test accounts against
ours, which needs the first content call (download or upload), so it waits for the test accounts
and that call.

The state database is built (2026-12-15, ARCHITECTURE §6, "The state database"): `crates/state`
keeps each account's remote tree in SQLite, applies Graph's delta page by page, each page with its
link in one transaction, handles restarts and resyncs (recording why a resync happened until the
engine has reconciled it), serves the folder tree selective sync shows (subfolders with what each
holds, lookups by id and path, the summary) and stores the exclusions, with the sync roots and base
tables M3 and M4 build on. An unreadable database is set aside, never deleted or silently reset.
Tested with scripted scenarios, property tests against a model drive (10,000 cases; they found a
deleted folder's tombstone arriving before a move out of it, now handled), a writer killed at
random moments, corruption, permission and migration tests, and the `delta_sequence` fuzz target.
The daemon applies Graph's delta to it (below); the live tests are still to come.

The provider side of the folder tree is built (2026-12-15, waiting for live tests; ARCHITECTURE
§5, "Reading the drive"): `crates/onedrive` reads the drive's delta and a folder's children page
by page from `/drives/{drive-id}`, with `$select` and `$top`, into typed items (id, name, parent,
kind with the file's hash, a folder's child count, packages and shortcuts to shared items, size,
tags and times), follows only Graph's own paging links, and turns an expired delta link into a
typed resync (apply or upload differences), never an empty drive. Pages are capped and taken
whole or refused whole; ids, names and drives are checked. Tested with unit and property tests
(paging assembly, every address on Graph, the timestamp reader against an independent day count),
hand-written fixtures of both drive types against the fake server (paging, changes, deleted items
of each shape, the three resyncs, throttling, the `401` refresh, links off Graph, escaped ids,
refused pages), and the `drive_items` fuzz target. Its live tests
(`live_delta_enumerates_the_whole_drive`, `live_root_children_agree_with_delta`) are written and
wait for the test accounts; they also settle what ARCHITECTURE §5 lists under "Checked live".
The daemon reads them into the state database (below).

Both were reviewed again and hardened on 2026-12-22 (ARCHITECTURE §5 and §6, the points of that
date), waiting for live tests: an item with an unusable name or parent is reported and no longer
stops the account; a refused link, a sequence that never ends and a changed root id each have a
way out that deletes nothing; error answers are capped and never hide their status; the tree says
when it is settled, which an abandoned change sequence had hidden; absurd sizes no longer break the
listings; and every read sees one state. **Live checks added:** a shared folder added by hand to
the personal test account, listed with and without `Prefer: Include-Feature=AddToOneDrive`
(`live_added_shared_folders_with_and_without_the_header`); a Personal Vault in the same account,
which `live_root_children_agree_with_delta` allows and counts.

A review the same day found that not ready; its findings are fixed, each with a test, and wait for
the live tests too: walks of the tree no longer read the whole drive for each folder; an unreadable
database can be replaced without the loss ever going unnoticed; what the provider only left out is
not acted on before the drive, asked for the item by its id, says that it is gone; a folder that
comes back is listed in full; one ladder leads out of every failure of the change feed; the engine
can plan only through `SettledTree`; one process works on a database at a time, and
`Store::delete` removes an account's.
**For the core and the daemon:** keep each account's `DatabaseId` and give it to `Store::open`; tell
the user about `Replaced`, `Lost` and `Exchanged`; call `Store::delete` when an account is removed;
keep the `Outline` by revision and work it out off the D-Bus thread; ask the drive about
`SettledTree::questions` by id and give what it says to `Store::record_answers`, all of it in one
call, with the change feed waiting meanwhile, and again until there are no questions left; call
`Store::remove_drive` for a drive that was replaced and has no folder. All of it is done
(2026-12-22, `crates/core`, ARCHITECTURE §4, "The folder tree in M2"). **Live
check added:** what delta lists when a folder is restored from the recycle bin, on both drive types.

The daemon and the command line are built (2026-12-22, waiting for live tests; ARCHITECTURE §4, "The
folder tree in M2"): `crates/core` runs the change feed of every account into its state database,
with the way out of each failure, rests, sign-out and shutdown at any step, and the databases'
identities in the account file (format 3); the tree, its totals, the items that can't be synced
and the excluded folders are on D-Bus; `asya-drive-cli accounts` and `folders` print them, in text
or JSON. Tested against a fake Microsoft (paging, resync, refused pages, restart in mid-sequence,
sign-out during a fetch, databases lost, replaced and newer, large folders) and the CLI as a
program on a private bus. **Still to do before the first release:** the window's wording for the
new states; a rest after a given-up feed ends with a
restart; shell completions.

**M3, begun: downloads** (2026-12-22, waiting for live tests; ARCHITECTURE §5, "Downloads" and "One
item by id"): `crates/onedrive` fetches a file's content with resume, checked by size and
QuickXorHash, and asks for one item by id with proof when it is gone. It takes content from a redirect
and from Graph itself, which work and school drives change to **on 1 April 2027**; the second form is
tested against a fake only. The engine keeps and reports files served otherwise than described, and its
limit of restarts holds over restarts of the program. **Still to do:** to be seen live, what Graph answers for an item in a locked
Personal Vault and for one whose permission was taken away. The live tests need a few files
in each test account (an Office file and a Live Photo among them), and the id of one deleted by
hand in `ASYA_DRIVE_LIVE_DELETED_ITEM`.

**M4, begun: the provider's writing side** (2026-12-22, waiting for live tests; ARCHITECTURE §5,
"Writing to the drive"): `crates/onedrive` creates folders, uploads with sessions that go on after a
restart, renames, moves, sets times and deletes to the recycle bin, each only for the version we
knew and each safe to repeat after a lost answer; and checks names against OneDrive's rules. One
review the same day; its findings are fixed, each with a test.

**M4, begun: the engine syncs both ways** (2026-12-29, written, not built yet, waiting for live tests;
ARCHITECTURE §6, "The engine"): with `Settings::two_way` the engine creates folders, uploads, renames, moves and
deletes to the recycle bin on the drive, each recorded so that a crash or a lost answer ends with one item;
looks only at what the watcher reports where that is enough; stops for deletions of either side; and merges a base
made while only downloading. A crash, a failure, a refusal and a lost answer at every step and every write, random
courses with changes on both sides, and HTTP tests against the fake Graph are written. The daemon follows (2026-12-29,
not built yet; ARCHITECTURE §4, "The interface in M3"): an account syncs both ways once its setup is confirmed, one
that has not agreed only downloads until `SyncBothWays`; the side and the answers of a stop, the new groups
of issues, uploads and changes in the progress and the activity; notices taken over from a former
folder's journal; a folder that moved keeps what is known of it. Its review's eight findings are mended
(2026-12-29, not built yet), each with a test: the last look into a folder is directly before its deletion, whatever
makes something new has a record until its fate is known, nothing is called up to date while a change waits,
an edit does not wait for a refused rename, a full disk does not stop uploads. The random courses got harder: changes of
the drive at every step, several events in a cycle, a clock that goes back, reports of the watcher, listings in
several pages, and two computers with one drive. For M6, large files can wait
(`Settings::large_files_wait`). A second look closed seven of the eight; what it still found is mended too
(2026-12-29, not built yet). The `Drive` trait no longer has anything of OneDrive's in it: hashes, versions and
partial downloads are neutral, a new item can have an id that is written down before the request, and the last look
into a folder with its time limit is the provider's side. Google's own rules are in the
state database, the planner and the engine too, with Google Drive behind the trait (2026-12-29, not built yet, waiting for
live tests; ARCHITECTURE §6, "Google's own rules"): documents as pages, a question before a document is deleted, equal
names, items in several folders, a trash that takes a folder's content along, versions overtaken in the same moment.
The random courses have a Google drive as well, for one computer and for two. The nine findings of its review are mended
(2026-12-29, not built yet): a link never stays silent while its document is in the trash, and what Google no longer
shows stays here. Two things need the live tests: what Google does with an item restored below a trashed folder, and,
with a second account that shares a file and ends the sharing, how lost access is reported. **Still to do:** the window; the core's and
D-Bus's side of Google's groups and answers; retrying one group of issues alone; the live tests.

**M4, a job of its own: a SharePoint token for uploads, before 1 April 2027** (built in
`crates/onedrive` 2026-12-22, waiting for live tests and for the owner's step below; ARCHITECTURE §5, "A
token for SharePoint's upload addresses"). Until both are done, an organisation whose addresses carry no
`tempauth` gets files up to 250 MB only; larger ones are an error that says why. A review's seven findings
are closed (2026-12-29, not built yet), each with a test but for the documentation check: a `403` or a
second `401` from SharePoint leaves small files to Graph and gives large ones the reason, small files
without the permission cost one look at the drive, and a slow token for SharePoint no longer holds up Graph.
- **What the owner does:** in the Entra admin centre, App registrations, Asya Drive, API permissions, Add a
  permission, SharePoint, Delegated permissions, `MyFiles.Write`, Add. Note what the column "Admin consent
  required" says for it. Nothing else, and nobody who is signed in notices: a registration only lists
  what may be asked for.
- **What works then without a change in the code:** organisations whose administrator approves
  Asya Drive for everyone; its uploads get their token from the sign-in they have.
- **What then changes in the code:** somebody has to ask the user, which only a page of Microsoft's can. The
  sign-in gets one more scope, `https://{host}/MyFiles.Write`, for work and school accounts only. A first
  sign-in knows neither the kind of account nor the host, so it is a second step: after
  `upload_consent_missing` the core offers it, with the host from the drive's `webUrl`, as a sign-in as the
  same account (`/authorize` takes scopes of several resources; the code is exchanged for Graph's as
  now). With it come the texts for the four `upload_…` codes in DESIGN. When the column says "Yes",
  users cannot agree themselves, and the step is the administrator's approval page instead.
- **People with a client id of their own** add the same permission to their registration.
- **Not verified,** no page of Microsoft's says it: that upload sessions accept `MyFiles.Write` (the
  [file picker page](https://learn.microsoft.com/onedrive/developer/controls/file-pickers/) lists it for
  writing to a user's OneDrive; sites may want `AllSites.Write`), and whether SharePoint says `403` or `401`
  where it is not enough; whether it needs an administrator;
  whether personal drives change too (the announcement does not name them; they get no token); and, by
  running it, that one refresh token serves both resources (one page says so, the
  [code flow's](https://learn.microsoft.com/entra/identity-platform/v2-oauth2-auth-code-flow) table asks for
  a subset of the first request's scopes). The
  live test `live_an_upload_address_without_tempauth_opens_with_sharepoints_token` answers the first and the last with
  today's service, by taking `tempauth` out of an address.

**M3, begun: the user's files** (2026-12-22, waiting for live tests with the engine; ARCHITECTURE §6,
"The user's files"): `crates/local` checks a sync root, scans it, and writes, moves and trashes in it, each
step only when the disk still shows what was expected. Two reviews, for lost files and for security;
their findings are fixed, each with a test. Run on ext4, XFS, Btrfs, F2FS and tmpfs in a virtual machine,
with full and failing disks and power cuts (`tools/local-tests/run.sh`, not part of CI). **Still to do:**
moving a sync root, and the Trash portal for the Flatpak.

The watcher for M4 is built (2026-12-22; ARCHITECTURE §6, "Watching the local side"): `crates/watch`
tells the engine where to look again. Tested with scenarios, property tests on a real folder, a real
queue overflow, limits and lost permissions simulated, and real mounts in a user namespace. The
engine uses it to know when to look; its live tests come with the engine's.

**M3 and M4, begun: the planner** (2026-12-22, waiting for live tests with the engine; ARCHITECTURE §6,
"The plan"): `crates/sync` compares the three trees and gives the steps, the checks each makes right
before it acts, the questions, the safety stops and the reports. A table of cases and a simulation with
crashes and stale observations test it. What was moved out of an excluded folder no longer goes to the
trash one plan later, and a deletion waits until nothing here speaks against it (2026-12-29, not built
yet). **Still to do:** less memory for the trees, 440 to 680 MiB at 500,000 items.

**M3, begun: the engine** (2026-12-22, waiting for live tests; ARCHITECTURE §6, "The engine"):
`crates/engine` runs the plans of one root, download only: cycles on a thread of its own, recovery,
resumed downloads, waiting, issues, safety stops, and one value with everything there is to show.
Its journal stays a file of its own (2026-12-29). Tests on a real folder and a real database put a crash, a
failure, a refusal and a clean stop at every step and every write of the database, run random courses on both
sides, and go over HTTP against the fake Graph; those of 2026-12-29 are written and not built yet. The findings of
its full review are mended (2026-12-29, not built yet), each with a test. The window shows what changed in the
trash with the other notices (2026-12-29, not built yet).

**M3 and M4: the engine's live tests** (2026-12-29, written, not built and never run yet; waiting for the test
accounts): `crates/engine/tests/live.rs` runs the engine against a real OneDrive or Google Drive, in 19 scenarios: the first download;
new, changed and large files up, with a restart in the middle of an upload and of a download; renames, moves and
renames of only the case; deletions; edits on both sides and against a deletion; two computers; joining a folder with
files; the safety stop; names the drive refuses; a folder left out; new files that go up before their folder leaves, and its return; files
that went missing in a folder while it was out; either version of a conflict kept; the drive's version changed before
and after the choice. Eight more are about Google alone: two files of one name; a file in several folders, as far as Google still makes one; a document
renamed and moved with its page; a deleted page and both answers; a file added to a folder that is being deleted; a file saved on
both sides at the same moment; a kept version with the other in its history; a conflict whose file was only renamed there.
Like every live test that writes, in all three crates, they
run only on a drive that was marked by hand ("Things the owner has to do by hand"; the `testing` skill). Not covered live: a throttled account, a change feed that has to start again, a
kept version whose upload loses its answer or meets a version saved there in that moment (Google's is then overtaken;
OneDrive refuses the upload, which makes a second conflict: only the simulation has both), whether OneDrive's history has
the drive's version after the one from here was kept (Google's test looks into it), and
what is put into a Google folder between the last look into it and its way to the trash: the fake server's tests have
that. Whether a file was in several folders each run prints. **Still waiting:** that
somebody whom an upload to Google overtook is told, until a run printed that it happened in at least 1 of its 6 rounds.

**M3, begun: the daemon hosts the engine** (2026-12-29, written, not built yet; ARCHITECTURE §4, "The
interface in M3" and "Syncing in M3"): `crates/core` checks and binds the folder, runs one engine per account,
pauses, resumes, finds a moved folder again, takes a replaced drive, also in another folder, and serves progress, activity, issues and
safety stops; `asya-drive-cli` has `setup`, `status`, `issues`, `pause` and `resume`. Tests run the core
with a fake Microsoft on private buses, over restarts, setups cut short, a sign-out while files come and a lost
database. The findings of its full review are mended (2026-12-29, not built yet), each with a test. **Still to
do:** the window's pages; the live tests.

**M5, begun: choosing folders after the setup** (2026-12-29, written, not built yet; ARCHITECTURE §4, "Choosing
folders and changes that wait"): `crates/ipc` and `crates/core` (`pending.rs`, `tree/choice.rs`,
`syncing/selection.rs`, `syncing/leaving.rs`) show what a choice does, hold it for its seconds with Undo, make it
and follow the folders until they have left; `asya-drive-cli choose` does the same with a question first. Tests
run the core with a fake Microsoft over a cancelled, a held and a replaced choice, edits and moves during the
seconds, a restart in the middle, a crash, a refusing trash, open and unreadable files, a safety stop, a missing
folder, and a folder that is deleted or moved away by hand while it waits and is then chosen again. In the engine
(ARCHITECTURE §6, "The plan") new files go up before their folder leaves, the end of a folder is told with the
number of files that stayed, and what went missing in a folder that was left out is no deletion; the random courses
of the planner and of the engine choose folders too. `crates/core/tests/google_troubles.rs` does it with a Google account:
the pages of documents leave and come back, a page the user changed stays, and one deleted meanwhile asks
nothing. The findings of its full review in the core are mended (2026-12-29, not built yet). **Still to do:**
the window's page (DESIGN §19). The engine's live tests of it are written and wait for the test accounts; the daemon's part has
none.

**M5, begun: conflicts** (2026-12-29, written, not built yet; ARCHITECTURE §6, "The engine"): `crates/state` keeps each
pair, `crates/engine` lists them, keeps one of the two versions or marks them as reviewed. Tests put a crash, a
failure, a refusal and a full disk at every step of both ways, on both kinds of drives, and the random courses keep
versions too, also with two computers. The findings of its full review are mended (2026-12-29, not built yet), each
with a test. The D-Bus members (ARCHITECTURE §4, "Deciding about conflicts"), the counts in the account's status and
`asya-drive-cli conflicts` are written with their tests, for a Google account too
(`crates/core/tests/google_conflicts.rs`), not built either. **Still to do:** the window's page
(DESIGN §10); who changed
the drive's version (`modified_by`), which the state database doesn't have; random courses in which two
computers choose folders, which they never do now. The live tests are written and wait for the test accounts.

**M6, begun: the daemon on the desktop** (2026-12-29, written, not built yet; ARCHITECTURE §4, "The daemon's
life on the desktop"): `crates/core/src/life/` starts at login, shows the tray icon and the notifications, holds
large files back on a metered network, stops for sleep and asks again when the network is back; the settings are
on D-Bus. `asya-drive-cli` has `settings`, `sync-anyway` and `quit`, and answers a safety stop (`review`), a
missing folder (`locate`) and a replaced drive (`use-new-drive`). Tests run against fake services on private
buses. The window's side is written too (the settings, `Metered`, the requested page, quitting). The findings
of the daemon's full review are mended (2026-12-29, not built yet), each with a test. **Still to
do:** "Save diagnostics" through the real save dialogs (written, `crates/core/src/diagnostics/` and the window's
dialog, 2026-12-29, not built yet), on GNOME, KDE Plasma and in the Flatpak; the device code sign-in of the CLI (written, not built yet) on real accounts, personal and of an
organisation that refuses such codes; to be seen on GNOME
and KDE Plasma.

**Before a folder of the drive can be a root** (now a root is always the whole drive): `crates/engine`,
`there::read`, takes the drive's top folder when the bound one is not there. That is right only for the top,
whose id can change. For any other folder it must refuse and ask the user, or the whole drive would be compared
with what is in that one folder. And the note of a folder that came back (`returned_folder`) belongs to the drive:
with two roots on one drive it may go only when the engines of both have looked.

**Recorded for M3 and M4** (ARCHITECTURE §5 and §6): plan only against a settled tree and act on an
absence only when `fate` says `Gone`, and look at everything the base has in a folder before it goes
to the trash; after a resync
match missing and new items by path and hash before planning, and carry exclusions and sync roots
over by path; hold back unusable items and what is below them, never delete them; check the name
and parent an upload returns, with live uploads of names like `v1.0.0`; report a local name that
collides with the Personal Vault.

## The first release is v1.0.0 (the owner, 2026-12-30)

With everything: OneDrive and Google Drive, Linux, Windows and macOS, files on demand with the file managers' menus,
the new-version button. The number is set when the release is prepared. It goes out only when the owner has tried
it with real accounts and says so.

## Files on demand (in the first release; the owner, 2026-12-30)

Files that take no space until they are opened, on Linux, Windows and macOS (ARCHITECTURE §7). Nothing of it is
built yet.

- **F1** The state "online only" in the planner, the database and the simulation, with the rules of §7 as invariants.
- **F2** Linux: `crates/vfs`, the program that mounts, moving an existing folder over, the engine on the storage folder.
- **F3** Windows: the Cloud Files API, tried first in the VM as an unpackaged program.
- **F4** macOS: the File Provider extension. Waits for the owner's decision on the Apple Developer Program.
- **F5** The window and the CLI: the choice when an account is set up and for one that is there, "Always keep on
  this device", "Free up space", what is online only and how much space it saves.
- **Looking at a folder downloads nothing** (the owner, 2026-12-30; ARCHITECTURE §7, rule 10). Shown before it is the
  default on Linux: a folder of online-only pictures, videos and PDFs opened in Files and in Dolphin with previews on,
  the search index of both desktops, and a backup program (DESIGN §20.11). Nothing may come down.
- **F7** The add-ons for Dolphin and GNOME Files: "Download now", "Always keep on this device", "Free up space" and the
  marks (the owner, 2026-12-30; ARCHITECTURE §7). "Download now" is in the window and the CLI too.
- **F6** Tried with a real drive on each system, with files of our own.

## Phase 2: Google Drive for everyone

A client id of our own for Google, so that nobody needs to make one: Google's verification and
perhaps its yearly security assessment (below). Google Drive itself is in phase 1 (G1 to G3).

## Phase 3: files on demand

Moved into the first release (the owner, 2026-12-30): see "Files on demand" below phase 1.

## Phase 4: more

OneDrive shared folders and SharePoint libraries, Dropbox, Box, Nextcloud/WebDAV; sharing links from
the app.

## Decisions still to make

Taken in the project by industry standards and ease of use, recorded in `docs/DESIGN.md`, without
waiting for the owner (CLAUDE.md, "How to work"), except where money or the owner's accounts are
involved.

- **Google's scope for a client id of ours** (phase 2; for the user's own it is decided: the full
  `drive`, ARCHITECTURE §5): full `drive` (restricted: verification and a yearly security
  assessment) or `drive.file` (no assessment, but the app only sees files it created or the user
  picked). Users can always bring their own client id.
- **The client secret of a client id of ours at Google** (phase 2; the user's own is decided: the
  Secret Service only, ARCHITECTURE §8): Google's desktop OAuth clients send a
  `client_secret` with the token request even with PKCE, and Google documents it as not
  confidential. Shipping it means wording the "no client secret" rule as "no confidential secret".
  GitHub's secret scanning recognises these (`GOCSPX-…`) and push protection blocks them on this
  public repository, so the decision also says how: a recorded bypass with its reason, or injected
  at build time. Either way it never appears in logs.
- **Servers with nobody logged in**: syncing there needs a second token store besides the Secret
  Service (for example `systemd-creds`, sealed with TPM2 or the host key), which the "Secret Service
  only" rule forbids today (ARCHITECTURE §8).
- **The owner check without a systemd user manager** (before M6/R1, with the Flatpak): a
  distribution without systemd, or a session without its user manager, is refused today (the check
  fails closed). The security review proposed a weaker check there (same uid, a `ProcessFD`, a
  single `NSpid` entry, no confining snap or AppArmor label, and the window saying a weaker check
  was used); it is adopted only once it has been proven against a real Flatpak squatter started
  with `--own-name` (ARCHITECTURE §4, "Without a systemd user manager").
- **File manager integration** (phase 4 or later): sync status emblems and "Share link" in
  Nautilus, Dolphin and others need one plug-in per file manager, which the "no desktop
  dependencies" rule forbids today. A decision for the owner if users ask for it.

## A visible screen for the tests

The switch `ASYA_DRIVE_TEST_SCREEN` is written (2026-12-29; `docs/DEVELOPMENT.md`, "A visible screen for
the tests"; `tools/desktop-tests/README.md`, "On your screen"), not yet built or run. How each display is
shown nested was read in the source and options of KWin 6.8.4, Mutter 51.2 and Xwayland 24.1.15.
What only the first visible run can confirm:

- **The nested KWin of the Rust tests**: it opens at 800×800 and 1280×800 on a scaled desktop, the
  windows in it get the focus when they ask for it (`tst_accounts.qml` moves it between two windows),
  the clipboard works there without a real key press, and `Window.Minimized` is reported
  (`tst_main.qml`).
- **GNOME**: `gnome-shell --devkit` with its viewer in the container, without systemd: PipeWire and
  WirePlumber carry the picture, the Shell starts before it has a monitor, and that monitor is
  1280×800.
- **KDE**: the container's KWin finds the GPU the desktop draws on, and the wrapper opens the
  window again after the crash on purpose.
- **X11**: Openbox and the size checks under Xwayland.
- **Packages**: `packaging/run.sh` hands the desktop's socket to its containers; that the test users
  there can reach it through the user mapping, and the window opens from the Flatpak's sandbox.
- That nothing is left behind after each: no process, no `asya-drive-test-screen-…` folder.

## A new version (the owner, 2026-12-30: as in Asya Mail)

- **Settings > About tells of a newer version**, asked at GitHub's public list of releases only when the user
  presses "Check for a new version": no timer, none at the start, nothing phones home. Asya Drive opens the page of
  the release and installs nothing itself. Its states: before, looking, none newer, offline, failed, newer than the
  newest one, a newer one with the sentence of the package this one came in, and three months old. Written in
  DESIGN first; the question goes through the daemon, since the window uses no network.
- **Installing over the version before is tried for every package** (Flatpak, .rpm, .deb, .exe, .dmg), with
  accounts signed in and a sync under way: afterwards the accounts, the settings, the folders and the choice of
  folders are as they were, no file is changed or sent again, and the new daemon goes on. The .rpm and .deb do
  the part without an account in `packaging/tests/installed_checks.py`.

## Found with the first real accounts (2026-12-30, Fedora 45, Plasma)

A OneDrive for work with 21 files and a Google Drive with 10,185 files and 98 GB. Mended: the watcher under the
unit's filter, a change during a long plan, a message that never left. Still open:

- **Files with the same name in one Google folder** (83 there) are only listed, and the user is to rename them on
  Google Drive. That is a lot to ask: one of them could come down under a name with a number.
- **The Google client is too hard for most people**, the owner among them. Decide on a client of our own (the owner
  has to make it): unverified it works for at most 100 users, with Google's warning.
- **The desktop portal refuses the daemon** in opening a page or the file manager (xdg-desktop-portal 1.22); the way
  after it works. Probably since the daemon's `/proc` entries cannot be read; not proven.

## Small points to close before the first release

Findings of the reviews that lose no file, leak nothing and crash nothing (CLAUDE.md, "Check what
changed, once"). They are closed together before the first release.

- **A stall seen once** (2026-12-22): a window took over 30 s to start in one of 20 loaded test runs
  and never again in thousands. The cause is unknown; the test now records the threads' state.
- **"Move to trash" for a document that was edited meanwhile** (2026-12-29, `crates/sync`): the answer is about the
  document, not a version of it, so it also goes when somebody edited it on the drive after its page was deleted
  here. It can be taken out of the trash there. Asking again for an edited one would be kinder.
- **An answered safety stop that never ends** (2026-12-29, `crates/engine`): one file of it that nobody can judge
  for good, such as one the account lost access to, keeps the stop in the view as answered, and the count of the
  last 24 hours does not begin anew at once. Nothing is deleted for it.
- **A journal that could not be taken over** (2026-12-29, `crates/core`) stays, and is used again if the
  user returns to the same folder and drive.
- **`SyncBothWays` whose write is reported as failed but reached the disk** (2026-12-29): a crash before
  the next write leaves the account syncing both ways. The user had agreed.
- **Notifications after a clock that was ahead** (2026-12-29, `crates/core`): while a notice with a time in
  the future stands, later ones of its group send no notification. The list of issues shows them all.
- **Moving a folder while it is read, on Windows** (2026-12-30, `crates/local`): Windows moves no folder while one in
  it is open, so Explorer says "in use" while a scan or a download is in it. How long that can last in a large
  folder is still to be measured there; the scan could keep fewer folders open.
- **The window's account screens** (2026-12-22, `app/`):
  - `app/tests/support/late_object_server.rs` repeats code of `crates/ipc/tests/start_race.rs`; move
    it to `crates/test-bus`.
  - With Orca, once: a switch that is on is read out as on, a sort button as chosen, and the field of a
    client secret as a password field, with nothing of its text. The QML tests of switches, check boxes
    and sort buttons run with Qt's accessibility on as well, where Qt writes its own state over ours;
    Qt 6.8 does that only for a real screen reader, so there these runs are skipped.
  - With Orca, once: the folder tree, with a folder partly checked, its level and place in the description,
    and the toast with Undo.
  - With Orca, once: the page Conflicts, a card with its two versions and the line about what becomes of it.
  - The line about conflicts that can't be listed adds up the pages the window holds, five at most: with
    more than 500 conflicts it can say too few until the daemon gives the number for the whole list.
  - A name being typed can be lost when Asya Drive is quit from the tray (DESIGN §2): the daemon could
    answer the calls that come for a short time after `Quitting`.

**Seen once and not explained (2026-12-29).** In three runs of `tools/pictures` on the owner's Plasma, between
22:06 and 22:13, no page that the stand-in daemon asked for opened (settings, conflicts, the safety stop, choosing
folders): the window stayed on the account, though news of the account reached it. The same programs opened them in
every run before, between and after. Tried without bringing it back: a busy processor, a build beside it, the
window covered, other paths to the programs, a longer wait. The same way opens a page from a notification, so it
stays on this list. The tool now stops with the window's log and its calls when a page does not open.

## Things the owner has to do by hand

- ~~Register this app's own Entra app registration~~: done 2026-12-15, client id
  `ad35f57e-d23f-4a68-a1fb-42d6b1c559c8`, redirect `http://localhost`, public client flows allowed
  (ARCHITECTURE §5). It is in the source as `BUILTIN_CLIENT_ID` (`crates/onedrive`).
- Work and school sign-in: by Microsoft's default, users may not consent to an unverified
  multi-tenant app, and `Files.ReadWrite.All` often needs an administrator's consent even for a
  verified one. Publisher verification needs a Microsoft AI Cloud Partner Program account, which as
  far as we know is open only to organisations with a verified domain, so it may not be possible
  for this project. Until then work and school users need their administrator's consent or their
  own client id (ARCHITECTURE §5).
- Rename the app registration in the Entra admin centre to "Asya Drive" (App registrations, the app,
  "Branding & properties", Name): Microsoft's sign-in page shows that name. The client id stays.
- **The test accounts of the live tests, once for each of the three** (OneDrive personal, OneDrive work or
  school, Google). Never an account with real files, a company's or a private one:
  1. Create the account. The Google one also needs a client ID and secret of its own: ARCHITECTURE §5 ("The
     user's own client id") has the steps, the top of `crates/gdrive/tests/live.rs` the two commands that store them.
  2. Sign in, with the test account and no other. The engine's tests use these sign-ins too:

     ```bash
     ASYA_DRIVE_LIVE=1 ASYA_DRIVE_LIVE_ACCOUNT=personal cargo test -p asya-drive-onedrive --test live -- --ignored --nocapture --exact live_browser_sign_in
     ASYA_DRIVE_LIVE=1 ASYA_DRIVE_LIVE_ACCOUNT=work cargo test -p asya-drive-onedrive --test live -- --ignored --nocapture --exact live_browser_sign_in
     ASYA_DRIVE_LIVE=1 ASYA_DRIVE_LIVE_ACCOUNT=google cargo test -p asya-drive-gdrive --test live -- --ignored --nocapture --exact signing_in::live_sign_in_browser
     ```
  3. In the provider's web page, make a folder called `Asya Drive may delete everything here` at the top of the drive
     (My Drive at Google): one, the account's own, no shortcut. It is your word that everything in the account may
     be lost. No test and no agent makes it, and without it no live test writes anything.
  4. Move files that lie directly at the top of the drive into a folder, Google documents too. The drive may
     have at most 1000 items and 1 GiB.
  5. For the tests that read, put a few small files into a folder. In the OneDrive accounts: an Office file and a Live
     Photo among them, one shared folder added to the drive, and one file deleted by hand, whose id goes
     into `ASYA_DRIVE_LIVE_DELETED_ITEM`.
  6. OneDrive work or school, after the first run of the engine's tests: `live_deletions_go_to_the_trash_and_the_recycle_bin`,
     `live_the_drives_version_of_a_conflict_is_kept` and `live_this_computers_version_of_a_conflict_is_kept` fail at
     their end, and each says what the account's recycle bin has to have. Look there in the web page; if it is
     there, that test runs again with `ASYA_DRIVE_LIVE_BIN_SEEN=1`.
- Before the first release (`packaging/README.md`, "Releasing"): make the GitHub environment
  `release`, protect the `v*` tags and set the variable `RELEASES_ENABLED`; decide whether .rpm and
  .deb also come from a repository that updates them (COPR, openSUSE Build Service, a PPA), which
  needs an account and a signing key in your name; submit the Flatpak to Flathub.
  Before that, choose its app id: Flathub looks for the project at github.com/dogusp/asyadrive, from
  `io.github.dogusp.AsyaDrive`, and the repository is `asya-drive`. Either Flathub makes an exception, or the
  id becomes `io.github.dogusp.asya-drive` before anybody has installed anything.
