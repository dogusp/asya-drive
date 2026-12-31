# Design

How Asya Drive's window looks, reads and behaves. `qml-ui` builds from this file; `app/qml/Theme.qml`
holds the same tokens. When the code and this file disagree, one of them is wrong: fix it in the
same change.

The owner approved the look on 2026-12-15 from mock-ups of the main window on GNOME (light) and on
KDE Plasma (dark, with the tray menu), the safety stop, and the tokens and controls. Those mock-ups
are not kept in this repository: **this file is the complete reference**, and everything they
showed is written out below. The first run, selective sync, settings and conflicts screens were
designed on the same day by the same rules.

## 1. Principles

1. **Nothing lost, nothing hidden.** Every screen that removes something says where it goes (the
   trash, the provider's recycle bin) before and after. The first words of a safety screen say
   what did *not* happen.
2. **Fewest steps for the common task.** Adding an account is three steps; the default answer to
   every question is the safe one and is already selected.
3. **Undo instead of "Are you sure?".** Actions that can be undone show Undo in a toast and wait
   before they touch anything (§4.5). A confirmation dialog is used only where undo is impossible
   (signing out, starting a folder again from scratch, leaving unsaved folder choices).
4. **At home on GNOME and KDE Plasma without copying either.** Our own controls, the desktop's own folder
   chooser, notifications and password store.
5. **The window and notifications are enough.** The tray icon is a shortcut; stock GNOME has none.
6. **Plain words.** No "sync root", "delta", "token", "tenant" or "OAuth" in the interface.
   "Sync" is the verb; "folder", "this computer", "OneDrive", "trash", "recycle bin" are the nouns.
7. **Keyboard first, accessible always.** Every action is reachable by keyboard, every control has
   an accessible name, every colour pair meets WCAG AA.

## 2. Decisions

Each with its date and one line of reasoning. Headlines are mirrored in `CLAUDE.md`.

### Approved by the owner (2026-12-15)

- **Our own controls with a blue accent** (`#2457D6` light, `#7EA2FF` dark): one look on every
  desktop; blue is the colour users read as "storage, links, safe".
- **Inter, bundled**, with the type scale of §3.2: text measures the same on every distribution.
- **Radius 8 for controls, 10 for cards; controls 38 px high; spacing on a 4 px grid**: calm,
  roomy desktop proportions between GNOME's and Plasma's.
- **The window draws its own title bar, as Asya Mail does** (the owner, 2026-12-29; until then the desktop
  drew the frame): the same product on every desktop, with a place for the main menu. Who wants the
  desktop's frame can have it, where the desktop draws one (§4.6).
- **Accounts in a 236 px left sidebar with a status dot each; the main pane shows the selected
  account** (§4.2, §5): status header (icon, title, one-line detail, Pause, Open folder), cards for
  folder and storage, recent activity. Several accounts read at a glance, like a mail client's
  folders.
- **The safety stop** (§6): "nothing was deleted" first, two choices (bring them back, or move them
  to the provider's recycle bin), the file list, Esc changes nothing.
- **The tray is only a shortcut** (§11.2); the window and notifications suffice.
- **Default window about 820×640, resizable**: a status window, not a workspace.
- **No file browser in the app**: browsing files is the file manager's job; the remote folder tree
  exists only for selective sync.
- **English only** (the owner's decision): no translations and no language setting; every string
  in this file is the final wording.

### Decided by ux-designer (2026-12-15)

Window and layout

- **Minimum window 640×480**: half of a 1280 px screen when tiled side by side, and the height of
  the smallest laptop panels still in use.
- **At small sizes every page scrolls as a whole, bottom bars stay pinned**, the folder tree keeps at
  least three rows, dialogs shrink to the window and scroll their body: nothing is ever cut off.
- **Narrow layout below 760 px wide**: the cards stack and the header's buttons move under the
  title.
- **The window remembers its size and maximised state** (both HIGs ask for it); Wayland gives no
  position, so none is stored.
- **One window, pages inside it**: settings, conflicts, selective sync and the add-account flow open
  in the main pane. A second top-level window is awkward on tiling window managers and on Wayland,
  and every page is one Esc away from the account.
- **Dialogs are in-window sheets over a scrim** (libadwaita and Kirigami both moved to this), for
  the same reason.
- **No menu bar, no hamburger menu**: the app has few actions and all of them are visible;
  Settings sits at the foot of the sidebar.

Wording and keys

- **Sentence case everywhere** ("Open folder", not "Open Folder"): GNOME wants header case on
  buttons and KDE wants title case, so we take the case both read naturally and OneDrive uses.
- **Dialog buttons: Cancel on the left, the action on the right**; flow pages: forward at the bottom
  right. GNOME's order, chosen over KDE's because forward is always bottom-right in the flow.
- **Ctrl+, opens Settings** (GNOME's shortcut); Ctrl+Shift+, (KDE's) works too.
- **Ctrl+Q and Ctrl+W close the window; sync carries on.** Stopping the daemon is the explicit
  "Quit Asya Drive" in Settings and the tray, so nobody stops syncing by habit.
- **"Quit Asya Drive" closes the window too, and the window never starts the daemon again by
  itself**: only a new start of the app does (§4.5), so a Quit means quit.
- **Ctrl+Z belongs to a focused text field first**; elsewhere it undoes the toast's action.

Colour and type

- **Our accent stays blue**; the desktop's accent colour is not followed: contrast is checked once
  and the product looks the same everywhere.
- **One extra colour, `control`** (§3.1), for the edges that carry a control's state (text field
  border, unchecked check box, switch track when off): the approved line colours are 1.6:1 and
  1.9:1 against the surface, below WCAG's 3:1 for such edges.
- **Success green is never small text in light mode**: `#1E8A4C` is 4.4:1 on white, enough for
  icons, dots and large text (3:1) but not for body text (4.5:1).
- **Status words are in `text` or `muted`; the state colour is only for the dot and the icon**,
  including "Needs attention": one rule, and every pair passes AA.
- **The state is always written, never only a dot**: the sidebar's second line names it, so colour
  is never the only carrier (WCAG 1.4.1).
- **Account avatars**: the first letter of the account's name; accent when selected, neutral
  otherwise.
- **Account names**: "OneDrive" or "Google Drive" for a personal account ("Personal" until 2026-12-29, §18.1),
  the organisation's name for a work or school
  account ("Work" if Microsoft gives none); a name already in use gets " 2", " 3"; renamed in
  Settings › Accounts.
- **Sizes in the provider's units**: 1024-based labelled KB, MB, GB, TB, at most one decimal, as
  OneDrive shows them, so "1 TB" matches the user's plan rather than reading "1.1 TB". Speed
  limits in KB/s use the same KB (1024 bytes).
- **Icons**: Lucide (ISC licence, GPL-compatible), 2 px stroke, tinted from `Theme`. No provider
  logos: trademark rules, and a name reads as well.
- **System text size, reduced motion and high contrast are honoured** (§3.2, §13, §3.1).

Flows

- **Which drive to add is asked first** since the first release has both (2026-12-29, §18.2). Until then
  there was no provider step, and Google Drive wasn't mentioned before it works (no dead buttons, no
  promises).
- **Sign-in happens in the system browser**, with a waiting page, a way to copy the address, and
  Cancel; the password store is checked *before* the browser opens, so nobody signs in for nothing.
- **The client ID is per account**: two accounts of different organisations may need different
  ones. "Use your own client ID" lives under Advanced on the sign-in page and opens by itself when
  Microsoft says the organisation must approve the app.
- **Signing in again must be the same Microsoft account**: the daemon compares one canonical
  identity (the Graph `/me` id, plus the tenant id for work or school accounts, plus the `/me/drive`
  id and drive type) with the stored one and refuses another, keeping the old sign-in and
  discarding the other account's tokens unstored; otherwise one account's folder could start
  syncing with another account's files.
- **"Sign in" is the one word for signing in again** (button, dialog title, notification): one
  action, one name.
- **An account exists from the moment sign-in succeeds**, as "Setup not finished" until the folder
  is chosen: closing the window mid-way loses nothing and leaves no orphan key.
- **The folder step offers "Use another account"**, not Back: going back to sign-in means dropping
  this sign-in, and the button says so.
- **Sync folder: `~/OneDrive` for personal, `~/OneDrive - <organisation>` for work or school**, as
  Microsoft's own client names them, at most 255 bytes, with bidirectional overrides removed; a
  taken name gets " (2)". Refused places say why, in one sentence, under the field.
- **A folder that already holds files is merged, not refused**: re-adding an account over its old
  folder is common and safe, because conflicts keep both copies.
- **A missing folder is found again only by its identity**: "Locate folder…" resumes only when the
  chosen folder has the stored file system id, inode and birth time; any other folder is a new
  folder merged with OneDrive (nothing deleted there). "Download again" asks first, because the
  likeliest cause is a disk that isn't connected.
- **Selective sync stores exclusions**: everything not unchecked syncs, so new folders sync by
  default (OneDrive's behaviour); files outside folders always sync.
- **Unchecking a folder never trashes a file that exists only on this computer**: right before
  trashing, each file is compared with its OneDrive copy; files without one stay and are listed.
- **Every Undo is a pending change** (§4.5): nothing is touched until the grace period ends; when
  in doubt (the window closes, the daemon stops, the account signs out) the change is cancelled,
  because cancelling is the side that keeps files.
- **Conflicts**: "Keep both" is the default and needs no action; "Keep only this" puts the other
  copy in the trash and the recycle bin, with Undo.
- **The safety limit can be changed but never turned off**: 1–90 % of the files in the OneDrive
  folder and 1–10,000 files; above 90 % it would no longer stop anything real. "Your OneDrive
  folder itself disappears" (for example a disk that isn't connected) and "OneDrive suddenly looks
  empty" always stop, whatever the limit.
- **When OneDrive suddenly looks empty, "Check again" is the answer**, uploading is a secondary
  choice for someone who knows it was emptied, and deleting here is not offered at all: an empty
  listing is far more often a fault than a wish.
- **Approvals cover exactly what was shown**: a safety stop and a conflict carry an id or
  generation that changes when their files change; an approval for an old list is refused and the
  page refreshes. A conflict is checked again when its grace period ends.
- **The safety-stop footnote shows the live limits and links to Settings › Sync**: safety is a
  section of the Sync page.
- **The ignore list is global**, edited as rows rather than a text file, and applies both ways.
  **Ignoring is never a deletion**: a newly ignored item stays on both sides as it is.
- **Sync folders are checked again at the moment they are used**: the check returns a token bound to
  the folder's identity, and the daemon repeats every check when setup, locate or move uses it, so a
  folder swapped in between is caught. Hidden folders in home, `~/bin`, folders on `$PATH`, temporary
  folders, folders owned by someone else and folders under a parent others can write to are refused.
  A new sync folder is created private (0700).
- **A merge says what will be uploaded**: "The {n} files in it will be uploaded to OneDrive", so
  nobody publishes a folder's contents without being told.
- **Programs from OneDrive are never opened**: executables, scripts, `.desktop` files, AppImages,
  Flatpak references and files with an exec bit get **Show in folder** instead of **Open**. A
  double-click must not run something a stranger shared. (Since 2026-12-22 no file is opened, below.)
- **Every name inside a sentence is wrapped in a Unicode isolate** and control and bidirectional
  override characters are shown escaped, so a name can neither reorder the sentence around it nor
  hide its real ending.
- **Conflict copies carry a short computer name the user can see and change** (Settings ›
  General), not the full host name, which may say more than the user wants on a shared folder.
- **Notifications only when the user is needed**, never for a finished sync; none while the window
  is focused on that account (the window tells the daemon what it shows). Notification settings
  are the desktop's.
- **Bandwidth limits in whole KB/s**, as every sync client users know.
- **Signing out asks first** (signing in again takes the browser); it never deletes a file.
- **Moving the sync folder is one rename on the same file system**: the target is the chosen place
  plus the folder's current name, and must not exist; another disk or Btrfs subvolume is refused
  with the way to do it, since a copy across disks is a sync of its own.
- **Files are opened through the OpenURI portal with a file descriptor** (replaced 2026-12-22: only
  folders are opened, below), never by handing a path to
  another program: the daemon has already checked the file is inside the folder. Without the
  portal, and outside Flatpak, where it refuses the daemon (ARCHITECTURE §8, 2026-12-31), Show in folder uses `org.freedesktop.FileManager1.ShowItems`, Open folder runs `xdg-open`
  on the sync folder only, and single files are not opened: the fd is what makes opening safe.
- **The commands the window offers to copy are built by the daemon**: the watch-limit command
  names the limit actually reached with a value above the current one; the Flatpak command is built
  only for paths it can quote safely. A command the user pastes into a root shell must be exact.
- **SharePoint libraries** (2026-12-31, written, not tried yet; §22): below their account, each with a page like the account's; one field finds a site or takes its address; what is deleted there is deleted for everyone, and the safety stop says so.

### Decided by ux-designer for M1 (2026-12-15)

What the window shows while it can sign in but not sync (§15), and the rules M1 adds to the full
design.

- **M1 shows only what works**: the add-account flow ends at sign-in, the account page has no
  Folder card, activity or sync state, and the daemon's "Setup not finished" reads **Not syncing
  yet** until the folder step exists. A button that leads nowhere, or a sentence that promises
  syncing, would be a lie the owner tests against.
- **The step label shows only when a flow has two steps or more**: "Step 1 of 1" says nothing.
- **The account page names the account's address and type above its status**: the sidebar shows
  only the name, and two personal accounts ("OneDrive", "OneDrive 2") are told apart by address.
- **An account without a folder has no Folder card and no activity; its Storage card spans the
  page**: nothing can have synced, and an empty card would only say so.
- **Storage figures: used and free space are rounded down, totals to the nearest, "over the
  limit" up; one decimal below 10, whole numbers from 10**: "used" never reads full before it is,
  free space is never promised, and plans read as sold ("1 TB", "5 GB").
- **Storage says its state in words, not only in the bar's colour**: almost full (90 %), full,
  over the limit, no limit reported, not checked yet (WCAG 1.4.1).
- **"Last updated" shows only when the last check failed or cannot run**: a fresh figure needs no
  timestamp, a stale one must say how old it is. The daemon refreshes at start, every 30 minutes,
  when the window shows a figure older than 5 minutes, and on F5.
- **A missing password store is an account state of its own** ("Needs attention", **Try again**):
  a store that disappears after sign-in must not look like a sign-out, which would send the user
  to the browser for nothing.
- **Signing out keeps its confirmation dialog, without Undo**: it deletes the sign-in from the
  password store at once and getting it back takes the browser; OneDrive's "Unlink this PC",
  Dropbox and GNOME Online Accounts all ask first. Undo stays the rule for settings values.
- **Signing out never revokes anything at Microsoft**: Microsoft has no per-app revocation for a
  public client, and revoking sign-in sessions would sign the user out on every device. The key
  is deleted here and the copy in memory zeroised.
- **When the password store can't be reached at sign-out, "Remove anyway" removes the account now
  and the daemon deletes the key the next time the store answers**: no dead end, and no key left
  behind without a note to delete it. The daemon also keeps that note, without saying so, when a
  sign-out finds no key in an open keyring (2026-12-22, §9.4): it may be in another, closed one.
- **Signing out from Settings stays in Settings**: the user is managing accounts there; jumping to
  another account's page loses their place. The welcome page shows when no account is left.
- **The password store item is labelled "Asya Drive: {service} sign-in for {email}"** (§18.9): what users see
  in Seahorse or KWalletManager says what it is and whose.
- **A work account without a OneDrive is refused at sign-in with its own message**: Microsoft
  creates a work OneDrive only on its first visit, and "Sign-in didn't work" would hide the fix.
- **Single instance through `org.freedesktop.Application.Activate`**, passing on the launcher's
  activation token: the freedesktop standard GNOME and Plasma apps use; on Wayland only a token
  brings an existing window to the front. The token goes only to a holder of the name proven to be
  this very program: whoever holds a token can take the focus with it.
- **The window remembers its normal size, maximised state and the account shown last** in
  `$XDG_STATE_HOME/asya-drive/window.toml`, written on close; a stored size larger than the screen
  is shrunk to fit, without forgetting the stored size. Window state is the window's, not the
  daemon's.
- **A daemon that fails the owner check gets its own connection page**, "Asya Drive can't trust its
  background service", with the reason, and the window sends it nothing: the check is pointless if
  the window goes on talking.
- **After a sign-in in the browser the window asks for the desktop's attention**
  (`QWindow::alert`): the user is in the browser; GNOME shows "Asya Drive is ready", Plasma
  highlights the task. The window cannot take focus by itself on Wayland, and should not.
- **The browser's reply page is static, our colours, no logo**, and says to go back to Asya Drive.
- **Numbers are written the English way whatever the system locale** ("1,204", "5.3 GB"): the
  interface is English only, and a German "5,3 GB" inside an English sentence reads wrong.
- **Settings shows only the tabs whose settings exist**: M1 has Accounts and About; General and
  Sync come with what they set.

Added the same day, for the states the core crates gained (`crates/onedrive`, `crates/secrets`,
the owner check in `crates/ipc`):

- **A failure on this computer never says "Microsoft answered with an error"**: it has its own
  page, **Sign-in couldn't start** (§7.3), and "Sign-in didn't work" is kept for Microsoft's own
  answers. Blaming Microsoft for a local fault sends the user to the wrong place for help.
- **Throttling, missing permissions and an unreadable answer each get their own sign-in page**
  (§7.3): each has a different thing to do (wait until a time we can name, accept every
  permission, report it), and one generic page would hide it.
- **Every sign-in error carries a stable code and a details text**, shown under **Show details**
  with **Copy details**: a problem report then names the exact case, in every version.
- **A replaced OneDrive** (same person, new drive: the organisation recreated it) **stops an account
  that has a folder and asks before syncing with the new drive**, as a merge where nothing is
  deleted; **an account without a folder takes the new drive silently** (§5.2): with nothing
  synced there is nothing to protect and no choice to make, so a question would be noise.
- **A saved sign-in that turns out to belong to another account reads as "signed out", with its own
  sentence** (§5.2): the action is the same (sign in as this account), only the cause differs.
- **No keyring yet: Asya Drive asks the password store to create one at once**, as libsecret does,
  with a page saying why a "new keyring" window appeared (§7.3): pressing **Sign in with browser**
  was the decision, so a second button would be one more step for nothing.
- **No default keyring: the user picks one**, and Asya Drive never creates a second keyring next to
  theirs (§7.3, §5.2): which of their keyrings should hold passwords is theirs to say.
- **A password store that only takes unencrypted messages is refused with its own reason** (§7.3,
  §5.2), naming stores that work: a token sent in the clear could be read by any program on the
  session bus.
- **"None is running" is said only when none is**: a store that runs but fails or doesn't answer
  has its own sentence (§7.3, §5.2, §9.4), so the user is not told to install what they have.
- **Asya Drive never closes the desktop's unlock window** (§7.3, §9.4): GNOME Keyring before 51
  crashes when an app dismisses its prompt, taking the user's whole keyring down; **Cancel** stops
  Asya Drive waiting, the window stays until the user answers it, and the page says so.
- **"Not our service" has two bodies** (§4.5): "isn't" when the check proved the owner is not our
  service, "couldn't make sure" when the check could not be made; every reason has its own detail
  line. Saying "isn't" about a daemon we merely could not check would accuse our own service.

Added the same day, for the states the daemon reports (ARCHITECTURE §4, "The interface in M1",
§8):

- **Every way an account can end up signed out says why and what fixes it** (§5.2): Microsoft
  ended the sign-in, it belongs to another account, the password store no longer has it, the
  organisation must approve Asya Drive, a policy blocks it, permissions were withdrawn, Microsoft
  refuses the client ID. "Sign in" alone fixes only some of these, and a sign-in missing from the
  password store is never blamed on Microsoft.
- **A status that comes from an error has Show details with its code** (§5.2), like the sign-in
  pages, and the daemon keeps the details with the reason, so a report written after a restart
  still names the case.
- **A user's own client ID that Microsoft refuses gets "Sign in with the built-in ID" as the
  primary action** (§5.2): one sign-in fixes it for everyone whose organisation needs no approval,
  and where it does, the sign-in says so and offers the request to copy.
- **"Waiting for your keyring" also covers a renewed sign-in waiting to be saved** (§5.2): the
  user does the same thing (Unlock) in both cases, so one state and one sentence; the store's
  window appears only when the user presses **Unlock** (or signs in or out), never on its own.
- **A sign-out that fails says first that nothing changed** (§9.4): "Couldn't sign out of
  {account}", with the reason, Show details and **Try again**; the account stays as it was.
- **When the accounts can't be loaded the window says so and never shows the welcome page**
  (§4.5): an empty list would invite adding accounts again over ones that exist.
- **The limit of 1,000 accounts is said in plain words if ever reached** (§7.3), and told apart
  from "too many sign-ins at once" by the daemon's own errors, `TooManyAccounts` and
  `TooManySignIns` (2026-12-22; before, both were `Busy` and the window counted accounts, which
  is wrong while others are being added).
- **An account that is already signing in or out elsewhere says where to finish it** (§5.2, §9.4):
  another Asya Drive window or the command line; the user is not left with a dead button.

### Decided by ux-designer for M3 to M5 (2026-12-22)

What the window needs for the folder, selective sync and syncing itself, now that the core says what
can happen (§5.6, §5.7, §7.4, §8, §10.6, §17).

Problems, and how loud they are

- **What doesn't sync has three classes: To fix, Waiting, Good to know** (§10.6). Only the first
  gets a banner, a warning dot and a notification: a warning that never leaves, because a folder
  holds symbolic links, teaches people to ignore warnings.
- **Problems are grouped by what the user has to do**, not by cause or file: a hundred names to
  change are one job.
- **What waits by itself becomes "To fix" after 24 hours**: a file open in a program is normal, one
  that has not synced for a day is news.
- **A single failed check is not shown**; one that lasts 10 minutes is (§5.6). Networks fail for
  seconds all the time and Asya Drive tries again by itself.
- **An account that has not synced for 24 hours for a reason that isn't the user's gives one
  notification** (§11.1), so a quiet waiting state can't last for weeks unseen.

The folder on this computer

- **"The disk isn't connected" is said only when that is known**, and is then a quiet state without
  a notification: people unplug disks every day, and syncing goes on by itself. Otherwise the page
  says what it sees: missing, or another folder in its place.
- **An empty folder never deletes OneDrive and never offers to**: the page offers to download again.
  Someone who meant it can delete the files on OneDrive's website; a fault can't be told from a wish.
- **A folder others can write to stops syncing** and says how to change that: whatever they put in
  it would be uploaded in the user's name.
- **A place without a usable trash is refused** when it is chosen (§7.4), with the command that makes
  one where there is one. Asya Drive replaces and removes nothing without the trash, so a folder there
  would only half sync. When the trash is lost later, those changes wait and one banner says so.
- **"Not enough disk space", not "The disk is full"**: Asya Drive stops while a little is still free,
  and leaves that to other programs.
- **The space Asya Drive uses in the trash is shown** where space is the question and in Settings ›
  Accounts; Asya Drive never empties the trash. It is the user's, and holds other programs' files too.
- **Unchecking folders says that the space comes back only when the trash is emptied** (§8.4):
  people do it to free space, and would otherwise think it didn't work.

OneDrive's side

- **When Asya Drive's record of an account was lost, the account asks for its folder and its folder
  choice again before it syncs** (§5.6): the folders left out were only in that record, and
  downloading all of them unasked could fill the disk.
- **Files OneDrive sends differently are synced and explained once** (§10.6): they are usable, so
  they are no error; what the user has to know is that an edit becomes a second copy, and that the
  moving part of a Live Photo is only on OneDrive.
- **A full OneDrive is one banner, not a list of files**: one cause, one fix, and downloads go on.
- **Shared folders and notebooks appear in the folder tree without a check box**, with the reason:
  leaving them out would look like missing files.

Syncing

- **The page changes to Syncing only after a second, and the cards only after three** (§5.7): most
  syncs are shorter, and a flickering page looks like trouble.
- **No remaining time is shown**, only files and size: an estimate that jumps is worse than none.
- **Ten or more files of one kind in one folder are one line in the activity list**: one copied
  photo folder must not push everything else out.

Choosing folders

- **Choosing folders and starting don't wait for the first listing to end** (§8.5): on a large
  drive it takes minutes, and everything not unchecked syncs anyway.
- **Files are shown in their folder, never opened, by Asya Drive** (§10.1; replaces "Open" and the
  2026-12-15 rule on opening files): `crates/desktop` opens only folders, because opening could
  run something, and one button that always does the same is easier than two that depend on the file.
- **Early versions say what they don't do** (§17). Since 2026-12-29 a confirmed setup syncs both ways, so
  no page says "early version" any more; an account that only downloads says so itself (below).

### Decided while building the folder step and the syncing page (2026-12-29)

§17 was checked against the rest of this document and against the daemon's interface
(`crates/ipc`); where they disagreed, this is what holds.

- **Pause and Resume come in M3**, not M6: the daemon has them, and someone who sees an early
  version download must be able to stop it. Metered stays in M6.
- **What the drive needs is not made smaller by what is in the folder** (§7.4): how much of it is
  the same is known only once it was compared. For a folder that holds something the line says
  "Downloads up to {needed}", and a drive that doesn't fit is a warning with **Start syncing**
  enabled, since most of it may be there already; for a new or empty folder it stays an error.
- **A figure of 0 is not shown where it may mean "not known"**: the engine doesn't report the
  changes being applied and the bytes in the trash yet. "Applying {n} changes" shows from 1 on, and
  otherwise the detail is "Bringing your files up to date."; the trash is left out while small.
- **Changes among Getting ready, Syncing and Up to date are not announced** (§5.7), nor are their
  details: they come and go with every changed file. Every other state is.
- **`columnTime` is 130, not 70**: times are sentences ("2 minutes ago").
- **The rows of the transfers and the activity stay while what is in them changes**, so the keyboard
  focus stays where it is. Three and six are all there are, however many files sync.
- **An activity row shows its file in its folder** (Enter or a click). Rows about several files or
  about what went to the trash do nothing: there is no single file to show.
- **Leaving the Folder step keeps the account** as "Setup not finished", and Esc does nothing there
  (§7.1): a sign-in that worked is never thrown away by a stray key. Its row in the sidebar is
  selected during the step, which is about that account.
- **Download again** and **Sync with the new OneDrive…** open dialogs that start on Cancel: they
  delete nothing, but take long to undo, so Enter alone doesn't confirm. **Use this folder…** keeps
  its primary button: the user has just picked that folder.
- **Changing, losing or leaving the folder never deletes a file**; signing out of an account with a
  folder says that the files stay on this computer and on OneDrive.
- **A toast can offer one action** besides Undo, **Copy path** (§5.8). F6 goes to the action first,
  and the toast stays while it has the focus.
- **A problem this window doesn't know gets general words** that say syncing waits and nothing was
  deleted, never a guess (§5.6).
- **A file changed as it went to the trash is told until the user has read it** (§10.6): it is the one
  case where the last edit may be only in a place nobody looks.

### Decided while building the long lists, the safety page and syncing both ways (2026-12-29)

- **The setup says what both ways means before anything is chosen.** Directly under "Asya Drive keeps a
  copy of your {service} in this folder.": "Syncing goes both ways. What you change or delete in this
  folder is changed or deleted on {service} too, and the other way round. What is deleted here goes to
  {bin}; what is deleted there goes to the trash on this computer." It is also the accessible
  description of **Start syncing**, so a screen reader says it where it is agreed to.
- **Enter in the folder field never starts syncing.** It moves the focus to **Start syncing** when the
  folder can be used, and does nothing otherwise: one more Enter agrees, after the sentence was read.
- **A question about a folder is answered by its number.** The question can change under the pointer: the
  folder holds files by now, or the drive was replaced once more. Each new question has a new number, the
  answer carries it back, and the answer to another one counts for nothing. The button that says yes takes
  no key and no click for 500 ms after a question came or changed; **Cancel** always does.
- **An answer to a stop that comes late** is about that stop only. If the page shows the next one
  meanwhile, it stays free to be answered and says nothing of the answer before.
- **A file changed in the trash has two things to copy**: its row's **Copy path** gives the path there, and
  the copy button of its open details gives the details.
- **An account that hasn't agreed to both ways** (`SyncRootStatus.two_way` is false; set up before the
  daemon had it) keeps downloading and is never switched by itself. Its Folder card says "This account
  only downloads. What you change here stays on this computer." with **Sync both ways…**. That opens
  **Sync both ways?** — "First both sides are merged: files that are only in {path} are uploaded to
  {service}, files that differ are both kept, and nothing is deleted. From then on, what you change or
  delete in this folder is changed or deleted on {service} too. What is deleted there goes to {bin}." — **Cancel** (focused), **Sync both ways**. In the card and not as a banner: nothing is wrong,
  and a banner that never leaves is not read. There is no way back in the app yet: the daemon has none.
- **A replaced drive and a folder that was moved, copied or restored.** The new drive can't be taken for
  a folder that is not the one of before. The dialog **Choose the folder to go on with** says so, that
  the files stay and nothing is deleted, and has **Choose folder…**. The folder is checked as in §7.4
  and asked about: **Sync this folder with the new {service}?**, with how many files are uploaded and
  that a folder left behind no longer syncs (`AdoptDriveInFolder`). If the drive was replaced once
  more meanwhile, the question comes again. No signing out is needed.
- **A stored sign-in this version can't use** is shown as the missing one: the fix is the same, and the
  details say which it was. The words fit both: "… has no sign-in for {email} that Asya Drive can use".
- **`upload_permission`** ("To fix"): title "{n} large files need a permission", sentence "Files over
  250 MB need a permission Asya Drive doesn't have. Until then your changes to them are only on this
  computer.", **Try again**. It sent everybody to the administrator until 2026-12-31, also when Microsoft
  only wants the user's own yes; once the background service says which it is, §22.12's words take its place.
- **Leave them here** moves the group `only_here` to "Good to know" without a button, until another file
  joins. It does not vanish: the files are still only on this computer.
- **One group of "Files that can't sync" is open at a time.** Its files are read page by page as the
  reader goes on (§5.1's Activity page and the full list of a safety stop too), and only those around
  the reader are held, so there is no **Show more**. A row keeps its place while others come and go.
- **The keyboard in a long list.** Tab stops once, at the current row, then at its buttons; Up, Down,
  Page Up, Page Down, Home and End walk the rows; Up from the first one comes back to the heading. A
  thousand rows must not be a thousand stops.
- **These pages start on their heading**, which has the focus and is read out, and have **Back** at the
  top, which stays while the page scrolls. This holds for the safety page too (it replaces "Focus
  starts on the recommended button", §6): an Enter pressed once too often must not answer it. For
  500 ms after another question came, no answer is taken by key or click. **Check again** is not
  focused either.
- **The banner about the trash has no Show details**: it says the reason itself, and shows the command
  that makes a trash, with **Copy**.
- **Two banners at most, the rest as links**: each link leads to where the banner's button would.
- **A card of the safety page names the side**: "Delete them on {service} too", "Delete them on this
  computer too". Its file list says "Files that would be deleted on …" for the same reason.
- **"See what doesn't sync"** in the Folder card leads to the page also when nothing needs fixing, so
  that "Good to know" can be found without a banner.

### Decided while building Settings and the window's side of M6 (2026-12-29)

- **What nobody can say is never shown as "off".** A switch whose value is not known stands in the
  middle, in an outline, with a line that says so; a screen reader hears "partly checked". Using it
  turns it on. An appearance of a newer service reads "Not known". Settings that can't be read are
  not shown at all: the reason, **Try again** and **Show details** take their place (§9.1).
- **A switch moves at once and goes back when saving fails**, with "Asya Drive couldn't save this
  setting. Try again." Start at login waits where it was instead: the desktop has the last word. One
  change of a setting is on its way at a time, so what the user chose last is saved last.
- **A page asked for by a notification or the tray never ends work.** It waits for a dialog that is
  signing in, signing out or changing the folder; a dialog that only asks or tells closes. During the
  sign-in of a new account it is dropped with "Finish or cancel adding the account first." The
  sign-in dialog opens only if the account is still signed out. Conflicts opens the Activity page
  until it has a page of its own.
- **The window opens in the appearance of last time** (kept in `window.toml`), and its first page
  waits for the settings and for the page that was asked for, so neither light nor dark, nor another
  page, flashes by.
- **Quit asks nothing**: no file and no setting is lost, and opening Asya Drive starts it again. One thing
  can be: an account's new name that is still in its field when Asya Drive is quit from the tray or the
  command line. The window sends it, but the background service is stopping by then and may not take it.
  Quit in Settings saves it first, as leaving the Accounts tab does.
- **A request for the page that already shows changes nothing**: opened afresh it would forget the answer
  under way and where the list stands. One that could not open before the connection was lost opens when
  it is back.
- **Sync anyway is taken only while the account's page offers it**, since it can't be taken back.
- **Try again for start at login repeats what failed**, not an older wish that was granted: where the
  failure came from elsewhere, it asks for the other way than it is.
- **Metered is quiet and calm** like Syncing: not announced, and the two take turns no faster than
  §5.7 says, because small changes go on. The sidebar reads "Large files wait".
- **Every tab has its number of the final order from the start**; a setting the service doesn't have
  yet has no row (the safety limits, the skipped files, the computer's name, the speed limits).
- **Two answers on the safety page.** When the next question was answered before the daemon replied
  to the first, a toast says what became of the first one; it never stands beside the other
  question's answers.

### Decided by ux-designer for files on demand and a new version (2026-12-30)

The reasons and every text are in §20 and §21.

- **"Files download when you open them" is preselected** where it can work, on the Folder step; elsewhere it is shown disabled
  with the reason. A drive is often larger than the disk.
- **Choose folders says what appears here, the new choice when it downloads**, "Always keep on this device" is inside that: one
  order, no contradiction.
- **Changing over removes nothing by itself**, and space is freed only when the user asks, for files {service} was just seen
  to have. Freed copies don't go to the trash, which would free nothing.
- **"Always keep on this device" and "Free up space" are on the account's page "Files on this computer"**, with the desktop's own file
  chooser, on every system; Explorer and Finder have them too.
- **A file that can't be opened is told by a notification**, as the program itself only shows a system error.
- **A new version is asked for only by a button in Settings › About**; the daemon asks GitHub, and nothing is downloaded or
  installed by us.

## 3. Tokens

All live in `Theme`. Views never write a colour, size or duration inline.

### 3.1 Colour

| Token | Light | Dark | Use |
| --- | --- | --- | --- |
| `ground` | `#F4F5F7` | `#1A1C20` | sidebar |
| `surface` | `#FFFFFF` | `#202328` | main pane, cards, dialogs |
| `field` | `#FFFFFF` | `#2A2E34` | text fields, combo boxes, secondary buttons |
| `subtle` | `#F0F2F5` | `#2A2E34` | icon chips, list header bands |
| `line` | `#E2E4E9` | `#30343B` | card borders, the sidebar edge, progress track |
| `divider` | `#EDEEF1` | `#2C3036` | separators between list rows |
| `lineStrong` | `#C9CDD5` | `#4A505A` | secondary button border, dashed "Add account" border, neutral avatar (dark) |
| `control` | `#7D838E` | `#7A808B` | text field border, unchecked check box, switch track off |
| `text` | `#1B1C1F` | `#ECEDEF` | body text, titles, status words |
| `textSoft` | `#2E3138` | `#D5D8DD` | quiet buttons, the action column of lists, paragraphs on cards |
| `muted` | `#5B606A` | `#A3A8B1` | captions, second lines, placeholders, neutral avatar (light) |
| `accent` | `#2457D6` | `#7EA2FF` | primary buttons, checked controls, focus ring, selected avatar, syncing dot |
| `accentHover` | `#1B44A8` | `#96B4FF` | primary button hover |
| `accentPressed` | `#163A8F` | `#6B8FEB` | primary button pressed |
| `textOnAccent` | `#FFFFFF` | `#0E1730` | text and marks on `accent` (not `onAccent`: QML reads a property named `on` + capital as a signal handler) |
| `link` | `#2457D6` | `#8FB0FF` | links |
| `linkHover` | `#1B44A8` | `#B5CBFF` | link hover |
| `selected` | `#E3EAFB` | `#26324F` | selected sidebar row, selected list row |
| `success` | `#1E8A4C` | `#4CC38A` | up-to-date dot and icon (light: never small text) |
| `warning` | `#A65A00` | `#F0A54A` | needs-attention dot and icon, warning lines |
| `danger` | `#C2362B` | `#FF8A7A` | errors, refusal messages, "Sign out" |
| `successTint` / `successLine` | `#E3F3EA` / `#A8D5BA` | `#18271F` / `#3A6B52` | up-to-date icon circle, the recommended card on the safety page |
| `accentTint` / `accentLine` | `#E3EAFB` / `#B7C8F2` | `#22304E` / `#3B5285` | syncing icon circle, info banner |
| `warningTint` / `warningLine` | `#FBF0E1` / `#E8C79A` | `#3A2C17` / `#6B5129` | attention icon circle, warning banner |
| `dangerTint` / `dangerLine` | `#FCEBE9` / `#EDB7B1` | `#3B1E1B` / `#6E3A34` | error banner |
| `hoverOverlay` | `text` at 6 % | `text` at 6 % | laid over any control or row on hover |
| `pressedOverlay` | `text` at 12 % | `text` at 12 % | laid over any control or row while pressed |
| `scrim` | `#000000` at 32 % | `#000000` at 50 % | behind dialogs |
| `shadow` | `0 12 40` black at 28 % | `0 12 40` black at 50 % | dialogs, toasts |

**Contrast** (computed from the values above, WCAG 2.x):

| Pair | Light | Dark | Needs |
| --- | --- | --- | --- |
| `text` on `surface` | 17.0 | 13.5 | 4.5 |
| `text` on `selected` | 14.1 | 10.9 | 4.5 |
| `muted` on `surface` / `ground` / `selected` | 6.3 / 5.8 / 5.2 | 6.6 / 7.1 / 5.3 | 4.5 |
| `textOnAccent` on `accent` | 6.2 | 7.2 | 4.5 |
| `accent` on `surface` | 6.2 | 6.4 | 4.5 |
| `link` on `surface` | 6.2 | 7.4 | 4.5 |
| `warning` on `surface` | 5.1 | 7.6 | 4.5 |
| `danger` on `surface` | 5.4 | 6.9 | 4.5 |
| `success` on `surface` | **4.4** (icons, dots and large text only) | 7.1 | 3 / 4.5 |
| `control` on `surface` / `ground` / `selected` | 3.8 / 3.5 / 3.2 | 4.0 / 4.3 / 3.2 | 3 |
| `lineStrong` on `surface` | 1.6 | 1.9 | decorative only |
| focus ring (`accent`) on `surface` | 6.2 | 6.4 | 3 |

**High contrast** (`org.freedesktop.appearance` `contrast` = 1): `line`, `divider` and
`lineStrong` take the `control` colour, `muted` takes `textSoft`, and the focus ring grows to 3 px.

**Light or dark**: follows the Settings portal's `color-scheme` unless Settings › General says
otherwise; switches live, without a restart.

### 3.2 Type

Inter, bundled (`app/resources/fonts`, SIL OFL), weights 400, 600, 700. Sizes in pixels at a text
scale of 1.0.

| Token | Size / weight | Line height | Use |
| --- | --- | --- | --- |
| `title` | 24 / 700 | 30 | page and status titles |
| `dialogTitle` | 18 / 700 | 24 | dialog titles |
| `heading` | 15 / 700 | 20 | section and card titles (600 for the folder path and storage figure on cards) |
| `body` | 14 / 400 (600 for names and buttons) | 20 | everything else |
| `small` | 13 / 400 (600 for links and the "Add account" and "Settings" rows) | 18 | card details, list actions, paragraphs on cards |
| `caption` | 12 / 400 (600 for card labels) | 16 | second lines, times, sizes, footnotes |
| `label` | 11 / 600, upper case, tracking 0.06 em | 14 | sidebar section label ("ACCOUNTS") |

Paths and client IDs use the same font; tabular figures (`font.features: { "tnum": 1 }`) for sizes,
speeds and counts so columns line up.

**Text scale**: every size above is multiplied by the system's text scale (the ratio of the system
UI font to the desktop's default, as Qt's platform theme reports it), clamped to 1.0–2.0; heights
of rows that hold text grow with it. Its source, checked with M0: on GNOME the
`text-scaling-factor` setting (1.5 reaches the window as 1.5, with no double scaling; GNOME Shell
51), on Plasma the general font size divided by 10 (15 pt gives 1.5; KWin 6.8).

### 3.3 Spacing, sizes, radius

| Token | Value | Use |
| --- | --- | --- |
| `space1`…`space8` | 4, 8, 12, 16, 20, 24, 28, 32 | the only gaps and paddings |
| `pagePadding` | 28 (`space7`) top and bottom, 32 (`space8`) sides | main pane |
| `flowWidth` | 480 max | first-run and add-account column |
| `flowTopOffset` | 64 | the flow column's distance from the top |
| `paragraphWidth` | 560 max | long paragraphs (safety stop) |
| `sidebarWidth` | 236 | fixed |
| `controlHeight` | 38 | buttons, text fields, combo boxes, "Add account", "Settings" row |
| `rowHeight` | 48 | two-line rows: sidebar accounts, activity, file lists with a second line |
| `rowHeightCompact` | 40 | one-line rows (file lists) |
| `settingsRowMin` | 56 | settings rows |
| `tableHeaderHeight` | 32 | header rows of the tree and lists |
| `treeRowHeight` | 36 | selective sync tree; also combo box popup rows |
| `tableHeaderHeight` | 32 | the header over the tree |
| `treeDeepest` | 8 levels | from there on the indent of the tree stops growing (§19.3) |
| `disclosureTarget` | 24 | the triangle of a tree row: what can be clicked |
| `treeIndent` | 20 | per level; less where the names would have less than `treeNameLeast` |
| `treeNameLeast` | 80 | what a narrow tree leaves its names (2026-12-29) |
| `treeMinRows` | 3 | the tree card never gets shorter than three rows |
| `disclosureTarget` | 24 | chevron target in the tree |
| `columnSize` / `columnTime` / `columnAction` / `columnFolder` | 80 / 130 / 150 / 200 | fixed list columns |
| `avatar` | 32 | sidebar and settings avatars |
| `statusDot` | 8 | the disc of a sidebar mark |
| `statusMark` | 12 | the room of a sidebar mark, and its ring (§22.2) |
| `libraryIndent`, `libraryIcon`, `libraryRow` | 24, 24, 44 | a SharePoint library in the sidebar (§22.2) |
| `siteRow` | 60 | a site in the list that adds a library (§22.3) |
| `chip` | 30 | icon chip in list rows |
| `statusCircle` | 52 | the status icon circle in page headers and error pages |
| `appIconLarge` | 64 | welcome page |
| `checkBox` | 18 | check box |
| `switchTrack` / `switchThumb` / `switchInset` | 40×22 / 16 / 3 | switch |
| `progressHeight` | 6 | progress bars |
| `radiusControl` | 8 | buttons, fields, rows, avatars |
| `radiusCard` | 10 | cards |
| `radiusDialog` | 12 | dialogs, toasts |
| `radiusChip` | 7 | icon chips |
| `radiusCheck` | 5 | check boxes |
| `radiusSwitch` | 11 | switch track (thumb fully round) |
| `radiusProgress` | 3 | progress track and fill |
| `dialogWidth` / `dialogWidthWide` / `dialogWidthLarge` | 440 / 480 / 560 | dialogs; always at most the window width minus 2×`space6` |
| `toastMaxWidth` | 480 | toasts; always at most the main pane minus 2×`space4` |
| `focusRing` | 2 px `accent`, 2 px outside the control | every focusable control |
| `iconSmall` / `icon` / `iconStatus` | 16 / 20 / 28 | buttons and rows / banners / status circle |
| `pointerTarget` | 32 minimum | every clickable thing (a check box's target is its whole row) |
| `disabledOpacity` | 0.45 | disabled controls |
| `spinnerSmall` / `spinnerLarge` | 16 / 24 | spinners in rows and lines / on pages and in cards |
| `checkBoxBorder` | 1.5 | the unchecked check box's border |
| `tabUnderline` | 2 | the active tab's underline |

### 3.4 Elevation

Flat by default: cards have a 1 px `line` border and no shadow. Only dialogs and toasts float, with
`shadow`.

### 3.5 Timing

See §13 for motion. Other timings, also in `Theme`: `checkDelay` 300 ms (the pause after typing
before a path is checked), `undoGrace` 8 s (a toast's Undo window), `undoHoldLimit` 60 s (the
daemon's upper limit for a held change, §4.5), `toastUnseen` 60 s (how long a toast waits for a user
who is not at the window), `toastTurn` 3 s (how long one shows at least while another one waits),
`typeAhead` 1 s (letters typed in a tree within it belong to one name), `announceDelay` 500 ms (the
pause before a screen reader hears what a choice of folders does).

## 4. The window

### 4.1 Frame and size

- The window draws its title bar and frame (§4.6). The window title, "Asya Drive", does not change per
  page.
- Default 820×640 (600 until 2026-12-29, when the title bar came into the window); minimum 640×480; remembers size and maximised state (kept by the window's Rust
  side under `$XDG_STATE_HOME/asya-drive/`, never in the daemon's database).
- **What is remembered, and how** (2026-12-15). The window's Rust side keeps
  `$XDG_STATE_HOME/asya-drive/window.toml` (in the Flatpak, the sandbox's own state folder): `width`
  and `height`, the last *normal* (not maximised) size in logical pixels, so a change of display
  scale does not change it; `maximized`; and `account`, the id of the account shown last (an
  opaque id, never an address). The folder is created 0700 and the file 0600, written whole to a
  temporary file in the same folder and renamed over the old one. It is written when the window
  closes (Ctrl+W, Ctrl+Q, the frame's close button, the daemon's `Quitting`, and `SIGTERM` or
  `SIGINT`, which close the window the same way: a logout, `systemctl --user stop`, Ctrl+C in a
  terminal), not on every resize; a failed write is logged and nothing else happens. Once the new
  file is in place, a failure to flush the folder is logged, not counted as a failed write: the
  rename may then not survive a system crash, and the old file would be read.
- **Restoring** (before the window is first shown). A missing or unreadable file, or one larger
  than 4 KiB, gives the defaults; a key that is missing, of the wrong type or out of range (a width
  or height below the minimum or above 32,768) gives that key's default; unknown keys are
  ignored; an `account` that is not 1 to 64 ASCII letters, digits, `-` or `_` (the shape of the
  daemon's ids) is dropped and never written back. A file that is a symbolic link, not a regular
  file, or another user's, or in a folder that is a link, another user's, or one its group or
  others may write in, is not read (and a link in the file's place is replaced, never written
  through; writing makes the folder 0700 again). The size the window opens at is the stored one
  shrunk to the largest available area among the screens (2026-12-15: before the window is mapped
  nobody knows which screen it lands on, and Wayland never tells a position; on Wayland Qt knows
  no panels, so the area is the whole output and the compositor fits the frame), never below the
  minimum: on a screen smaller than 640×480 the minimum wins and the desktop handles the rest.
  When the window turns out to be on another screen, or moves to one, the stored size is fitted
  to that screen again, until the user resizes the window; a screen with no area is none (Qt's
  placeholder while a Wayland compositor that crashed starts again, seen in the KDE desktop
  test: fitting to it shrank the window to the minimum). The fitted size is not the user's
  choice and is never written: a window opened on a laptop's screen and closed without resizing
  keeps the size chosen on the large monitor (2026-12-15, the code review). Nor is anything the
  compositor does while it maps the window, before its first frame is shown (fitting the frame
  beside its panels, a tiling layout). And while the window is at such a fitted size, smaller
  than the remembered one, becoming maximised is not remembered: on that screen the window already
  fills what it can, and GNOME maximises a window that large on its own just after its first frame
  (Mutter's `auto-maximize`, seen in the desktop test), so the window would otherwise reopen
  maximised on the large monitor too. Once the user resizes it, it is their window again and a
  maximise is remembered; un-maximising always is. `maximized = true`
  opens the window maximised; un-maximising returns to the stored size. The account shown first
  is `account` when it still exists, otherwise the first in the sidebar.
- **Single instance** (2026-12-15): starting the app again raises the open window (ARCHITECTURE
  §4). The window serves `org.freedesktop.Application` at `/io/github/dogusp/AsyaDrive`, then asks
  for `io.github.dogusp.AsyaDrive` on the session bus without queueing (serving first, so an
  `Activate` that arrives the moment the name is its own is answered; one that arrives before the
  window exists is kept and carried out once it does). A second start that finds the name taken
  first **checks its holder** (2026-12-15, the security review): the bus's
  `GetConnectionCredentials` must give a pidfd, and the holder must run as the same user, under
  the same security label, in the same pid, mount and user namespaces, without `/.flatpak-info`,
  and from the same executable file (`/proc/<pid>/exe` the same device and inode as
  `/proc/self/exe`; or, after an upgrade replaced the file while the window ran, shown as this
  program's own path with ` (deleted)`). Only then does it call `Activate(platform_data)` on the
  checked unique name (so no new holder can slip in between), with `activation-token` set to its
  own `XDG_ACTIVATION_TOKEN` and `desktop-startup-id` to its `DESKTOP_STARTUP_ID`, each only when
  present and at most 512 bytes of printable ASCII, and then exits with status 0 without showing
  anything. The running window, on `Activate`: shows itself if minimised, keeps the page it
  shows, and asks for focus with the token it received (xdg-activation on Wayland, the startup id
  on X11). Without a usable token the desktop decides, as it does for every app: GNOME shows
  "Asya Drive is ready", Plasma highlights the task. Tokens longer than the limit or with other
  characters are dropped, never passed on. `Open` and `ActivateAction` answer with an error (the
  window opens no files and has no actions).
- **When the holder is not the window** (2026-12-15). The whole claim, from connecting to the bus
  to the holder's answer, has one deadline of 5 seconds. A holder that fails the check gets
  nothing, not even the token, and the log says who it is (unique name, pid, control group) and
  why ("held by a program that is not Asya Drive's window"); a holder that does not answer within
  the deadline is "held by a program that doesn't answer"; one that answers with an error is
  "held by a program that answered with an error" (a window that is closing answers so). In each
  case the start asks for the name again (the holder may just have quit) and, still taken when it
  may wait no longer, opens its own window; without a session bus it opens its own window too
  (which shows the No session bus page). How long it waits depends on the holder (2026-12-22, the
  code review):
  - One that **fails the check** gets one second request, at once, and no waiting: a program
    squatting on the name cannot delay a start by the 5 seconds. If another holder has come in
    its place by then, that one is looked at too, once.
  - One that **answered with an error** is our own window, closing: it refuses requests some
    milliseconds before it gives the name up. The start subscribes to `NameOwnerChanged` for the
    name, asks for it again, and then once more on every change until the deadline. Asking just
    once (as before) lost that race in 1 start of 9 to 33 on a busy machine and left a window
    without the name, beside which every later start opened another, all writing one
    `window.toml`. When another start that waited gets the name first, this one hands over to it.
  - One that **does not answer** is given up on 500 ms before the deadline; that time is for the
    second request and for waiting for a release the same way. (Before, the deadline had passed by
    then and the second request was never sent.)
- **A window that is closing** (2026-12-15). From the moment the user closes the window (or a
  signal asks it to quit), `Activate` answers `org.freedesktop.DBus.Error.Failed` ("the window is
  closing"), and right after its event loop ends the window gives the name up, before it writes
  its size. A start at that moment therefore opens its own window instead of exiting on a promise
  nobody keeps. `Activate` is answered only once the window has taken the request to show itself
  (2026-12-15, after the desktop and integration tests caught a start answered, then dropped by a
  close that came before the showing): a request queued but not yet taken when the window closes
  is refused the same way, so every start that exits 0 was shown. Before the window exists (it is
  still starting) a request is answered at once, since the window shows itself anyway; the
  start's 5-second deadline covers the wait.
- **Many starts at once** (2026-12-15). At most one showing of the window is queued at a time;
  requests that arrive meanwhile are merged into it (the newest launch ids win) and are answered
  together when it is taken. A request
  without any launch id is acted on at most once a second (a loop in a terminal does not keep
  raising the window). The log has the first request of a burst at info, the rest at debug and
  counted in the next info line, at most one every 10 seconds.
- **No launch id is proof that the user asked** (2026-12-22, the security review: any printable
  text passes for one, and 500 made-up tokens raised the window 500 times in 0.35 s). So every
  showing for another start counts against one limit, whatever ids it brings: 3 in a row, then one
  every 500 ms. That is more than a person starts an app by hand, and bounds what a program in a
  loop costs; it does not stop such a program, which can open windows of its own just as well. A
  request beyond the limit is not lost: it
  waits for its turn, merged with those that come meanwhile (the newest launch ids win), and is
  answered when it is shown, well within the start's 5 seconds, or refused if the window closes
  first. An id the window system does nothing with counts as none: an activation token alone on
  X11, a startup id alone on Wayland. The warning about an unusable id and the line "shown for
  another start" follow the same spacing as the line about the request: at most one every 10
  seconds at info or above, the rest at debug.
- **A window that hangs can still be ended** (2026-12-22). `SIGTERM` and `SIGINT` ask the Qt
  thread to close the window, which a hung one never does. A process that is still there 3
  seconds after the first of them did not serve it: the next one gets its default action back and
  is raised again, so it ends the process at once, and whoever waits for it sees that the signal
  did. The window's size is then not written. The signals have a thread of their own and wait for
  the log at most 200 ms, because a Qt thread stuck writing a log line (a terminal stopped with
  Ctrl+S) would otherwise hold them up too. A second signal within the 3 seconds (an impatient
  second Ctrl+C) changes nothing; closing takes some tens of milliseconds, at most about a second
  when the bus does not answer the release of the name.
- **Flatpak** (recorded 2026-12-15, written 2026-12-31). Inside the sandbox
  the bus gives the holder's credentials as those of the sandbox's proxy, so the check above cannot
  prove the holder. There the window serves the same handshake as the daemon (ARCHITECTURE §4, "The Flatpak
  handshake") for its application id, and a second start accepts the holder only if it proves with it
  that it belongs to this Flatpak, before any launch id is sent. The AppImage does the same, as each start has a mount of its own. Whoever starts second proves nothing: showing
  the window is no secret.
- **How the launch ids reach the window system** (2026-12-15, decided when single instance was
  built; it closes the open point §16 had). The first thing `main` does, while the process still
  has one thread, is read `XDG_ACTIVATION_TOKEN` and `DESKTOP_STARTUP_ID` and remove both from the
  environment, so no thread, child process or later start inherits them and nothing ever sets an
  environment variable while Tokio's threads run. From then on the ids are values:
  The ids are removed only after checking that the process has exactly one thread
  (`/proc/self/task`); otherwise the environment is left as it is and the log says so.
  - **Wayland**: the window binds the compositor's `xdg_activation_v1` itself, on Qt's own
    `wl_display` with a private event queue (generated by `wayland-scanner` from the protocol's
    XML, vendored in `app/cpp/protocols/` and checked against its recorded SHA-256 at every
    build), and calls `activate(token, surface)` with the window's `wl_surface` (from Qt's
    platform native interface): once when the window is first shown, with the token it was
    launched with, and on every `Activate` that brings one. The global is bound for each
    activation and every object is destroyed right after (2026-12-15, the code review): nothing
    is kept that would dangle when Qt reconnects to a restarted compositor
    (`QT_WAYLAND_RECONNECT`); the KDE desktop test restarts KWin under an open window and
    checks that a launcher's start still activates it with its token. Qt's own path
    (`QWaylandWindow::setXdgActivationToken`) is private API that changes between Qt versions;
    `requestActivate()` reads the token only from the environment. Without a token the window
    calls `requestActivate()`, and Qt asks the compositor for a token of its own.
  - **X11**: before the window is first shown, the startup id goes to Qt's xcb plugin through its
    native function `setstartupid` and the launch time (the number after `_TIME` in the id) through
    `setappusertime`/`setapptime`; Qt then ends the launcher's startup sequence when it maps the
    window, as it does for any app it starts. An already open window cannot use `setstartupid`
    (Qt sends the "remove" message only on mapping), so for a later start it raises and activates
    (`_NET_ACTIVE_WINDOW` with Qt's own last user time) and ends the start's sequence itself with
    the standard `remove: ID="…"` message on the root window (the startup-notification
    specification, 20-byte `_NET_STARTUP_INFO` client messages) over Qt's own xcb connection. The
    time in a later start's id is never used (2026-12-15, the security review): it comes from
    another process, and a time from the future would let any start take the focus whenever it
    likes; the window manager's own focus rules decide. Qt 6.8 and later have all of these.
  What it needs to build: Qt Gui's QPA header `qpa/qplatformnativeinterface.h` (Qt's private
  development package), `wayland-scanner` and libwayland-client, libxcb, and a Qt Gui built with
  both Wayland and X11 support (`QT_CONFIG(wayland)`, `QT_CONFIG(xcb)`; the build stops with an
  error otherwise, so no package silently loses one of them). QPA is Qt's semi-private API: it
  may change in any minor release and the code calls its virtual functions, so the binary is
  built for one Qt minor version and the packages pin it (2026-12-15, the code review corrected
  the earlier claim that it was not tied to one version; ARCHITECTURE §9).
  Checked in the desktop tests (GNOME 49 and Plasma's KWin on Wayland, and an X11 session): a
  start from the launcher with a token raises and focuses the minimised window; a start from a
  terminal, without a token, makes GNOME mark the window as ready and KWin bring it forward, each
  by its own focus rules; on X11 the window carries its launch id and the sequence of a later
  start is ended.
- **Wide layout** (760 px and wider): as described per page. **Narrow layout** (below 760 px): the
  folder and storage cards stack; the header's buttons wrap to a row under the title; the safety
  page's two choices stack; the conflict columns stack.
- **Small heights**: every page scrolls as a whole; bottom bars (flow, selective sync) stay pinned
  to the bottom of the pane; the tree card keeps at least `treeMinRows` rows and the page scrolls
  around it; dialogs centre on the whole window, are `min(their width, window − 2×space6)` wide and
  scroll their body while title and buttons stay put.

**Windows and macOS** (2026-12-30): the same window. Its file is in `%LOCALAPPDATA%\Asya Drive` and in
`~/Library/Application Support/Asya Drive`; a second start brings the open window to the front there too; the dialogs
for files and folders are the system's own. ARCHITECTURE §8, "The window's program", has the rest.

### 4.2 Regions and the sidebar

```
┌──────────── sidebar 236 ────────────┬──────────────── main pane ─────────────────────┐
│ ACCOUNTS                            │  page (padding 28 / 32)                        │
│ [P] Personal                      ● │                                                │
│     OneDrive · up to date           │                                                │
│ [W] Work                          ● │                                                │
│     OneDrive · syncing 3 files      │                                                │
│ [+ Add account]                     │                                                │
│                                     │                                                │
│ [⚙ Settings              Ctrl+,]   │                         toast (bottom centre)  │
└─────────────────────────────────────┴────────────────────────────────────────────────┘
```

**Sidebar** (`ground`, 1 px `line` on its right edge, padding `space5` top and bottom, `space3`
sides, rows `space1` apart):

- The label "ACCOUNTS" (`label`, `muted`), `space2` below it.
- One row per account (`rowHeight`, padding `space2` × `space3`, `radiusControl`): avatar
  (`avatar`, `radiusControl`, the first letter in `small` 700; `accent` fill with `textOnAccent` when
  selected, else `muted` fill with `surface` text in light and `lineStrong` fill with `text` in
  dark), `space3`, the name (`body` 600, `text`) over the state (`caption`, `muted`), and at the
  right the mark (§22.2; its disc is `statusDot`). Selected row: `selected` fill. Hover: `hoverOverlay`.
- `space2` below the last account: **Add account** (`controlHeight`, dashed 1 px `lineStrong`
  border, `radiusControl`, plus icon `iconSmall`, `small` 600 `textSoft`).
- A spacer, then **Settings** (`controlHeight`, no border, gear icon, `small` 600 `textSoft`, the
  shortcut "Ctrl+," at the right in `caption` `muted`).
- The sidebar is hidden during the first run (no account yet).

**Main pane** (`surface`): one page at a time. Pages: the account page (§5), its sub-pages
(Activity, Conflicts, Choose folders, the safety stop), Settings, and the add-account flow.
Sub-pages show a quiet **Back** button (arrow icon) at the top left and the account's name as a
`caption` above the title.

**Toasts** float at the bottom centre of the main pane (§12.10).

### 4.3 Keyboard, everywhere

| Key | Does |
| --- | --- |
| Tab / Shift+Tab | next / previous control; order: sidebar list → Add account → Settings → page, top to bottom, left to right → toast (last, when one shows) |
| F6 / Shift+F6 | jump between regions: sidebar, page, toast; on an account page without a control, its header (§15.7) |
| Up / Down in the sidebar | move between accounts; the page follows (navigation list) |
| Ctrl+1 … Ctrl+9 | show account 1–9 |
| Ctrl+, (also Ctrl+Shift+,) | Settings |
| Ctrl+N | Add account |
| Ctrl+O | open the current account's folder in the file manager |
| F5 | check for changes now (current account) |
| Esc, Alt+Left | back to the account page from a sub-page or Settings; cancel a dialog |
| Ctrl+Z | in a focused text field: the field's own undo; elsewhere, while an Undo toast shows: Undo |
| Ctrl+? | the keyboard shortcuts dialog |
| Ctrl+W, Ctrl+Q | close the window (sync carries on) |

Opening a page moves focus to its first control and the page's accessible name (its title) is
announced. Focus is always visible (`focusRing`), including on list rows.

### 4.4 Where GNOME and KDE differ, and what we chose

| Topic | GNOME HIG | KDE HIG | Asya Drive |
| --- | --- | --- | --- |
| Capitalisation | header case on buttons | title case | sentence case (§2) |
| Dialog buttons | Cancel left, action right | OK, Cancel at right | Cancel left, action right |
| Preferences | separate dialog, applies at once | separate window, often Apply/OK | page in the window, applies at once |
| Preferences shortcut | Ctrl+, | Ctrl+Shift+, | both |
| Menus | primary menu in the header bar | menu bar | none needed |
| Window frame | client-side header bar | server-side title bar | our own title bar (§4.6); on a Mac with the system's buttons |
| Tray | none | system tray | a shortcut only (§11.2) |
| Sizes | decimal (GB = 10⁹) | binary (GiB) | the provider's, 1024-based labelled GB (§14) |

### 4.5 How the window talks to the daemon

These rules apply to every "What the daemon provides" table below. Names there are indicative;
`crates/ipc` owns the final shapes.

- **Who may call.** The daemon identifies every caller (ARCHITECTURE §4) and refuses the ones it
  cannot place: no pidfd, a sandbox other than our own app, or (natively) another pid namespace,
  such as a CLI run inside toolbox or distrobox, which is told to run on the host. In the Flatpak
  each sandbox has its own pid namespace, so our window and CLI identify themselves once per
  connection by proving they hold the key of this login in
  `$XDG_RUNTIME_DIR/app/io.github.dogusp.AsyaDrive/` (a mutual `Hello`/`Prove` handshake that never
  sends the key itself, ARCHITECTURE §4). The AppImage does the same with a key of its own (ARCHITECTURE §9). Of the callers it admits:
  - **own**: our own window and CLI only. This guards against mistakes and against other sandboxed
    apps; it is **not** a wall against the user's own unsandboxed programs, which can run
    `asya-drive-cli` like the user can.
  - **any**: any admitted caller.
  - The rule for "own": a call is "own" when it adds, moves or re-points a sync folder; changes a
    sign-in, a client ID or the safety limits; removes or uploads files (including changing what is
    ignored); opens a file in another program; renames an account; stops the daemon; or returns
    remote listings beyond what syncs here (the OneDrive folder tree, safety-stop file lists,
    conflicts and files that can't sync, who changed a file, Microsoft's messages). Everything else
    is "any": the names of files that sync, in status and activity, are the user's own files.
- **What the daemon broadcasts.** Signals and property changes reach every listener on the bus, so
  the caller check cannot cover them. Signals that carry own-only data (`SignInProgress`, and any
  other that carries a remote listing, a Microsoft message or another account's e-mail) are sent
  unicast, only to our own window's and CLI's connections. Own-only properties announce a change
  with an invalidation only, never their values. The broadcast `*Changed(account)` signals carry
  ids only.
- **Bounds, checked in the daemon.** Paths are valid UTF-8 and at most `PATH_MAX` bytes; only a
  leading `~/` is expanded. List calls take `limit` ≤ 500. `page`, `sort` and every choice are
  enums. An `excluded` folder list holds at most 10,000 ids, each checked against the account's
  drive. `grace` is 0…`undoHoldLimit`. Ids handed out (pending changes, check tokens, diagnostic
  previews, sign-ins) are random 128-bit values bound to the bus connection that received them.
- **Pending changes (Undo).** An undoable action is sent with a grace period and returns a change
  id; the daemon applies it when the grace ends, never before. **A grace of 0 applies at once**: the
  CLI sends 0, since a terminal has no toast.
  - `HoldPendingChange(id)` / `ReleasePendingChange(id)`: the window holds the change while the
    toast is hovered or focused, or while a screen reader keeps the toast open. The daemon applies a
    held change at `undoHoldLimit` (60 s) at the latest, whatever the window says.
  - `CommitPendingChange(id)`: a newer toast replaces an older one, and the older change is
    applied at once. The exception is a choice of folders: a newer one takes the older one's place, and
    the older is never applied (§19).
  - `CancelPendingChange(id)`: Undo.
  - Hold, Release, Commit and Cancel are accepted only from the bus connection that created the
    change; any other caller gets "unknown change".
  - A pending change is **cancelled**, never applied, when the window that made it closes (its bus
    connection drops), when the daemon stops, or when its account signs out. Cancelling is the safe
    side: nothing moves. The next time the window opens, the choice is as it was before. A choice of
    folders is different when the user closes the window: the window commits it first (§19).
  - Signal `PendingChangeFinished(id, applied | cancelled | failed{reason})`.
- **What the window shows.** `ReportView(account?, page, focused)` (own) tells the daemon which
  account and page the window shows and whether it has focus, so notifications about what the user
  is already looking at are not sent (§11.1). A dropped connection means "no window".
- **A page that is asked for** (2026-12-29). A notification or the tray leaves the page with the
  daemon, which announces `PageRequested`; the window takes it with `TakeRequestedPage`, at its start
  and at every announcement, and the daemon gives it once. §2 says when it waits.
- **No automatic restart.** The window starts the daemon (D-Bus activation) only once, when the
  window itself starts. Every later call is sent with the bus's "no auto-start" flag. When the
  daemon announces `Quitting` (Quit from the tray, the CLI or Settings), the window closes too. When
  the daemon disappears without announcing it, the window shows a full-pane page: title **Asya Drive
  stopped**, body "The part of Asya Drive that syncs in the background isn't running, so nothing is
  syncing.", primary **Start again** (the one explicit way to start it from an open window). The
  page watches the bus's `NameOwnerChanged` and leaves by itself when the daemon's name has an owner
  again (for example when it was restarted after a crash: by systemd, on Windows and a Mac by Asya
  Drive itself).
- **The connection pages.** Until the first answer, and whenever the daemon cannot be reached, the
  main pane holds one centred status page (§4.2's sidebar is hidden on these pages):

  | Page | Title | Body | Action |
  | --- | --- | --- | --- |
  | Connecting | Connecting to Asya Drive… | (a spinner) | none |
  | Asya Drive stopped | Asya Drive stopped | The part of Asya Drive that syncs in the background isn't running, so nothing is syncing. | **Start again** (reads "Starting…" while it starts) |
  | Asya Drive isn't answering | Asya Drive isn't answering | The part of Asya Drive that syncs in the background is running but doesn't answer. | **Try again** (asks again, never starts anything; the page leaves by itself on an answer or when the daemon changes) |
  | No session bus | Asya Drive can't be reached | The window talks to the part of Asya Drive that syncs over your session's message bus, and the bus can't be reached. | **Try again** |
  | Not our service (2026-12-15) | Asya Drive can't trust its background service | (A) The program answering in its place isn't the Asya Drive service installed on this system, so this window sends it nothing: no sign-in, no settings. (B) Asya Drive couldn't make sure the program answering in its place is the Asya Drive service installed on this system, so this window sends it nothing: no sign-in, no settings. Which body shows depends on the reason (the owner check, below). | **Try again** (checks the owner again; never starts anything) |

  Under the body, one detail line says why, in plain text, with any text from the bus escaped
  (§14): "It isn't installed for this session, so it can't be started from here.", "It couldn't be
  started: {error}", "It started but stopped again right away.", "It didn't answer in time.",
  "It's running but didn't answer: {error}", "The session bus refused the request: {error}",
  "The connection to the session's message bus closed.", and on the No session bus page the bus's
  own error alone ("Details: {error}"), since the body already says the bus can't be reached.
  **Try again** reconnects and then starts the daemon, like **Start again**: both are explicit
  user actions, so they may start a daemon the user had quit. Text from the bus is cut to 512
  characters before it is escaped, and the version is shown only when it looks like a version
  (letters, digits, `.`, `+`, `-`, at most 64 characters); anything else counts as no answer.
  M0's page "Asya Drive is running" is gone from M1 on: when the daemon answers, the window shows
  the accounts (§15.2), and both versions are in Settings › About (§9.5).
- **When the accounts can't be loaded** (2026-12-15). `ListAccounts` answers `Failed` when the
  daemon's core could not start (its state folder can't be used, its account file can't be read).
  The window then shows one more page of this kind, never the welcome page: an empty list would
  say "no accounts" and invite adding them again over ones that exist.

  | Page | Title | Body | Action |
  | --- | --- | --- | --- |
  | Accounts couldn't be loaded | Asya Drive can't load your accounts | Nothing was changed. The part of Asya Drive that syncs in the background couldn't read its list of accounts, so this window shows none rather than an empty list. | **Try again** (calls `ListAccounts` again; reads "Trying…" while it runs) |

  Under the body, the detail line "Details: {message}" (the daemon's message, cut, escaped and
  isolated as on the other pages) and a quiet **Copy details**, whose text is "Asya Drive error:
  accounts_unavailable", a line break and the message. The sidebar is hidden. The page leaves by
  itself when the daemon's name changes owner (the window then starts again from Connecting and
  the owner check) and when **Try again** gets the list. A daemon that stops after the failure (the
  M1 daemon exits when its core can't start) shows **Asya Drive stopped** instead, as any daemon
  that disappears. `ListAccounts` failing with anything else (no answer, a bus error) shows the
  matching page above. Icon `circle-alert` in a `dangerTint` circle.
- **The owner check** (ARCHITECTURE §4, 2026-12-15). Before its first call, and again whenever
  `NameOwnerChanged` names a new owner, the window checks that the owner of the daemon's name is
  our daemon. Until the check passes the Connecting page shows; when it fails, the Not our service
  page above. The page leaves by itself when the name gets an owner that passes.

  **Every failure of the check shows Not our service** (2026-12-15), the bus's own errors and the
  check's internal ones included, never "Asya Drive isn't answering": the owner was asked nothing,
  so the window cannot say it didn't answer. Only `NotRunning` (nobody owns the name, or its
  process is gone) leads elsewhere, to **Asya Drive stopped**.

  **Body and detail line per reason** (`OwnerError` in `crates/ipc/src/linux/owner/mod.rs`; 2026-12-15).
  Body A says the check proved the owner is not our service; body B says the check could not be
  made, which is also true of our own daemon on a system the check cannot read. `{path}`,
  `{state}` and `{error}` are text from outside: cut to 512 characters, escaped and wrapped in
  isolates (§14), as for the other detail lines.

  | `OwnerError` | Body | Detail line |
  | --- | --- | --- |
  | `OtherUser`, `NoUnit`, `WrongUnit`, `Transient`, `NoUnitFile`, `UnitGone` | A | It wasn't started by your session's systemd as asya-drived.service. |
  | `NotMainProcess` | A | It runs inside asya-drived.service but isn't the service's own program. |
  | `UntrustedFile { path }` | A | Its service file isn't one your system installed, or someone other than root can change it: {path}. |
  | `Handshake(NotProven)`, in the Flatpak and the AppImage | A | It didn't prove it belongs to Asya Drive. |
  | `NotActive { state }` | B | asya-drived.service isn't running right now (systemd says {state}), so Asya Drive can't check it. |
  | `NoSystemd` | B | This session has no systemd user manager, so Asya Drive can't check it. |
  | `SystemdTooOld` | B | Your systemd is older than version 253, so Asya Drive can't check it. |
  | `ManagerNotVouched` | B | The program answering as your session's systemd isn't the one your system started, so Asya Drive can't trust its answers. |
  | `NoProcessFd` | B | Your session's message bus can't name the program safely (that needs dbus 1.15.8 or dbus-broker 34, and Linux 6.5), so Asya Drive can't check it. |
  | `OutOfSight` | B | It runs in another sandbox than this window, so Asya Drive can't check it. |
  | `TimedOut` | B | The check didn't finish in time: systemd or the message bus didn't answer. |
  | `SystemBus(error)` | B | Asya Drive couldn't ask the system's message bus: {error} |
  | `Handshake(…)`, any other | B | Asya Drive couldn't check it: {what of the handshake failed} |
  | `Bus(error)`, `Systemd(error)` | B | Asya Drive couldn't check it: {error} |
  | `Internal(text)` | B | Asya Drive couldn't check it: {text} |
  | `OtherBus` | B | Asya Drive couldn't check it: the check was made on another connection to the message bus. |
  | any reason added later | B | Asya Drive couldn't check it: {the reason's own text} |

  `NotActive` takes body B: a unit that is stopping or reloading is most often our own daemon on
  its way out, and the page leaves by itself when the name changes owner. `{error}` is the bus's
  or systemd's error as the window already words it for the other pages (its name and message).
  The page's accessible description is the body followed by the detail line.
- **A call the daemon refuses as not ours** (`io.github.dogusp.AsyaDrive.Error.NotAllowed`, which
  our installed window never gets): a dialog **Asya Drive's background service refused this** —
  "It accepts this only from the Asya Drive installed on this system. If you started this window
  another way, start Asya Drive from your applications menu instead." — with **Close**. Nothing
  else changes.
- **One keyring prompt at a time.** The daemon keeps at most one Secret Service unlock prompt open
  (2026-12-22: and stops waiting for one of its background work as soon as the user signs in, signs
  out or unlocks, so theirs never waits behind it);
  a second request while one is showing waits for it.

### 4.6 The title bar

Decided by the owner on 2026-12-29: title bar, window buttons and the menu beside them as in Asya Mail. The
look and the behaviour are the same; the code is our own.

- **From left to right**, 44 high on `ground` over a 1 px `line`: the sidebar's button ("Hide the
  sidebar" / "Show the sidebar", `F9`; only while there are accounts), "Asya Drive" in `small` `muted`,
  empty space, the main menu's button (`F10`), and Minimise, Maximise or Restore, and Close.
- **The window buttons** are circles of 24 with a sign of 12, 3 apart, 10 from the top and 10 from the
  right: `text` at 9 % opacity, 16 % under the pointer, 20 % pressed. No red Close: calm. The whole corner
  can be pressed, not only the circles. A click leaves the keyboard focus where it was.
- **Empty space** drags the window; a double click maximises or restores it.
- **The main menu** has what belongs to the whole program: Check again (`F5`, on an account's page), Add
  account (`Ctrl+N`), Settings (`Ctrl+,`), Keyboard shortcuts (`Ctrl+?`) and About Asya Drive. Before the first
  account Settings and About are off. Quit is not in it: it stops syncing, and Settings says so beside the
  button.
- **While a dialog is open** the title bar stays free of its shade: the window can be moved, minimised and
  closed. Its two buttons wait for the dialog. The dialog has its place under the title bar.
- **The frame**: 1 px `lineStrong`, corners of 8. Maximised and full-screen windows have neither. On X11
  without a compositor see-through corners would show black, so they are square there; whether there is one
  is asked again when the window becomes active or changes its state, not in between.
- **Resizing** uses a band of 6 px inside the window's edges and 16 px along both edges at each corner.
  It lies inside because Qt cannot tell a Wayland compositor that a margin outside does not belong to the
  window; snapping and tiling would be off by it. The scroll bars of the pages keep clear of it.
- **Use the desktop's title bar** (Settings › General, off): the desktop draws frame and buttons, and ours
  becomes a tool bar with the two buttons. Offered on X11 and where a Wayland compositor has
  `zxdg_decoration_manager_v1` (Plasma); GNOME has none, and the row is not there. It is the window's own
  setting, kept in `window.toml` as `desktop-title-bar`, as is `sidebar-hidden`.
- **The keyboard**: `Tab` goes from the page through the title bar to the sidebar. With the sidebar hidden,
  its button takes the focus the sidebar would have had.
- No shadow and no window menu on a right click: Qt has no public way to either on Wayland.

**Windows and macOS** (2026-12-31). The bar and what is in it stay the same. The window buttons follow each system where
its users would miss something; what a system does itself is asked of it, never drawn after it. All of the above
is unchanged on Linux.

- **Windows 11: our circles stay, and the snap layouts open over Maximise.** Windows finds that button by asking the
  window what lies under the pointer, and wants `HTMAXBUTTON` as the answer
  ([Microsoft](https://learn.microsoft.com/windows/apps/desktop/modernize/ui/apply-snap-layout-menu)). From then on it
  tells Qt nothing about the pointer there, so the button is lit, pressed and clicked from Windows' own messages, as
  Windows Terminal does it. Our tip does not open there; Windows shows its layouts. The window gets the styles that
  snapping needs, so `Win+Z` and `Win` with the arrow keys work on it, too. Windows 10 has no snap layouts and stays as it was.
  - Not taken: Qt's `ExpandedClientAreaHint`, which draws Windows' own buttons. In 6.12 it decides about clicks while Windows only
    asks what lies under the pointer, and it would replace our look.
  - A snapped window keeps its round corners, as Qt does not say that it is snapped. The window is at least 640 wide:
    layouts with narrower places do not fit it, and Windows lets it overlap there.
- **macOS: the system's own three buttons, at the left, in place of our circles.** People look for them there, and they bring
  what cannot be copied: full screen and tiling from the green one, their greying in windows behind, VoiceOver's names.
  The system draws the frame as well, with its shadow, corners and edges to resize by; Qt cannot start a resize on a
  Mac, so our own edges did nothing there. Our bar begins right after the buttons and is as high as the system's compact
  one, which has the buttons in its middle; both are measured, not assumed.
  - Made with Qt's `ExpandedClientAreaHint` and `NoTitleBarBackgroundHint` (6.9, our package has 6.12) and an empty toolbar in the
    [compact style](https://developer.apple.com/documentation/appkit/nswindow/toolbarstyle-swift.enum/unifiedcompact). Not
    taken: moving the buttons by hand, which AppKit undoes when it lays the title bar out (Electron puts them back
    again and again).
  - **A double click** on the empty space does what the user chose in System Settings: zoom, minimise or nothing.
  - **Full screen**: the buttons leave, and the bar begins at the edge.
  - **The keyboard**: `Tab` does not reach the system's buttons, so `⌘M` minimises and `⌃⌘F` goes to full screen and back;
    the list of shortcuts has both, on a Mac alone. `⌘W` closes as before.
  - The buttons are light or dark as macOS is, also when Asya Drive is set to the other: their three colours are the same in
    both, and telling AppKit each change is not worth a second place that knows the appearance.

## 5. The account page

### 5.1 Layout

From top to bottom, `space6` between blocks (`space3` between the identity line and the header):

0. **Identity line** (2026-12-15): "{email} · {personal account | work or school account}"
   (`caption`, `muted`, plain text, selectable with the mouse so the address can be copied, not a
   tab stop; elided at the end, the full text as tooltip). The sidebar names the account only;
   this line says which Microsoft account it is.
1. **Status header** (one row in the wide layout): the `statusCircle` (the state's tint, §5.2) with
   an `iconStatus` icon in the state's colour; `space4`; the title (`title`, `text`) over the
   detail (`body`, `muted`); then the state's buttons, `space4` apart, secondary first, primary last.
   A state may have no buttons.
2. **A banner**, when something needs a look but sync goes on (§5.3).
3. **Cards** (two equal columns, `space4` apart; stacked in the narrow layout), each `radiusCard`,
   1 px `line`, padding `space4`:
   - **Folder**: label "Folder" (`caption` 600, `muted`); the path (`heading` at 600, `text`,
     middle-elided); "{kept} of {total} folders on this computer · [Choose folders]" (`small`,
     `muted`, the link in `link`).
   - **Storage**: label "Storage"; "{used} of {total} used" (`heading` at 600); a progress bar,
     `space2` below.
   While the account is syncing, a single **Transfers** card replaces both: up to three rows, each
   the file name (`small` 600, `text`) with "{done} of {size}" or "queued" at the right (`small`,
   `muted`) over a progress bar, `space3` between rows; then "and {n} more" (`caption`) when there
   are more. The cards come back when syncing ends.
4. **Recent activity**: heading "Recent activity" (`heading`) with **Show all** (link) at the right;
   then six rows (`rowHeight`, 1 px `divider` on top of each): an icon `chip` (`subtle`,
   `radiusChip`, `iconSmall` `muted` icon by kind), `space3`, the name (`body` 600) over the folder
   (`caption`, `muted`), the action (`small`, `textSoft`, `columnAction` wide), the time
   (`caption`, `muted`, `columnTime`, right-aligned). Actions: Uploaded · Downloaded · Renamed ·
   Moved · Moved to trash · Moved to recycle bin · Conflict · both kept · Removed from this
   computer (in the trash) · Can't sync. A row that has a page (conflict, can't sync) opens it.
   **Show all** opens the Activity page: the same list, all of it, newest first, loaded as it
   scrolls. Empty: "Nothing yet. Changes appear here as they sync."

**An account without a folder** (setup not finished, and every account in M1; 2026-12-15) has no
Folder card, no Transfers card, no banners and no Recent activity: nothing can have synced. Its
Storage card spans both columns. The page is then: identity line, status header, Storage card.

### 5.2 States

| State | Circle / dot | Title | Detail | Buttons (secondary…, primary) |
| --- | --- | --- | --- | --- |
| Up to date | success | Up to date | Checked 2 minutes ago | Pause, **Open folder** |
| Syncing | accent | Syncing | 3 files uploading · 48 MB left | Pause, **Open folder** |
| Paused | muted | Paused | Nothing syncs until you resume. | Open folder, **Resume** |
| Metered | muted (`clock`) | Waiting for an unmetered network | Small changes still sync; large files wait. | Sync anyway, **Open folder** |
| Offline | muted | Offline | Changes will sync when you're back online. | **Open folder** |
| Safety stop | warning | Syncing stopped to keep your files safe | {n} files would be deleted. Nothing was deleted. | Open folder, **Review** |
| OneDrive looks empty | warning | Syncing stopped: OneDrive suddenly looks empty | Asya Drive deleted nothing on this computer. This often passes; Asya Drive checks again every few minutes. | Review, **Check again** |
| Signed out | warning | Sign in to keep syncing | Microsoft ended the sign-in for {email}. Your files are safe. | Open folder, **Sign in** |
| Keyring locked | muted | Waiting for your keyring | Unlock it so Asya Drive can keep syncing. | **Unlock** |
| Folder missing | warning | Your OneDrive folder is missing | {path} isn't there. If it's on a disk that isn't connected, connect it. Nothing was deleted on OneDrive. | Download again, **Locate folder…** |
| Disk full (reworded 2026-12-22, §5.6) | warning | Not enough disk space | Syncing waits: too little is free on the disk with {path}, and Asya Drive leaves the last of it to other programs. Nothing was deleted. | Choose folders…, **Check again** |
| Setup not finished | muted | Finish setting up | Choose where your files go. | **Continue setup** |
| Password store missing (2026-12-15) | warning | Asya Drive can't reach your password store | Asya Drive keeps your sign-in in your system's password store, and none is running. Start it, or log out and back in. | **Try again** |
| Signed out, no folder yet (2026-12-15) | warning | You're signed out | Microsoft ended the sign-in for {email}. Sign in to continue. | **Sign in** |
| Keyring locked, no folder yet (2026-12-15; reworded the same day) | muted | Waiting for your keyring | Asya Drive keeps your sign-in in your keyring, and it's locked. Unlock it so Asya Drive can read and save your sign-in. | **Unlock** |
| Signed out, saved sign-in of another account (2026-12-15) | warning | Sign in to keep syncing | The saved sign-in for {email} belongs to a different account, so Asya Drive stopped using it. Sign in to keep syncing; your files are safe. | Open folder, **Sign in** |
| The same, no folder yet (2026-12-15) | warning | You're signed out | The saved sign-in for {email} belongs to a different account, so Asya Drive stopped using it. Sign in to continue. | **Sign in** |
| Signed out, sign-in missing from the password store (2026-12-15; `missing`) | warning | Asya Drive can't find your sign-in | Your password store's default keyring has no sign-in for {email} that Asya Drive can use. If you changed your default keyring, make the old one the default again and try again; otherwise sign in again. | Try again, **Sign in** |
| Signed out, the organisation must approve (2026-12-15; `admin_consent_required`) | warning | Your organisation has to approve Asya Drive | {Organisation} now lets only approved apps reach work files, so Asya Drive can't reach the files of {email}. Ask your IT administrator to approve Asya Drive, then sign in again. | Copy a request for your administrator, **Sign in** |
| Signed out, blocked by policy (2026-12-15; `blocked_by_policy`) | warning | Your organisation blocked the sign-in | A rule of {organisation} no longer lets {email} sign in from this app or this device. Your IT administrator can tell you why, and the details help them; then sign in again. | Copy details, **Sign in** |
| Signed out, permissions withdrawn (2026-12-15; `permissions_not_granted`) | warning | Asya Drive lost permissions it needs | The sign-in for {email} no longer gives Asya Drive every permission it needs. Sign in again and accept every permission Asya Drive asks for. If your organisation decides which permissions apps get, your IT administrator can grant them. | **Sign in** |
| Signed out, own client ID refused (2026-12-15; `client_refused`, the account uses its own client ID) | warning | Microsoft refused your client ID | {email} signs in with a client ID of your own, and Microsoft no longer accepts it: it may have been deleted or changed in the Microsoft Entra admin center. Sign in with Asya Drive's built-in ID, or change the client ID. | Change client ID…, **Sign in with the built-in ID** |
| Signed out, built-in client ID refused (2026-12-15; `client_refused`, the account uses the built-in ID) | warning | Microsoft refused Asya Drive's sign-in | Microsoft no longer accepts the sign-in Asya Drive uses for {email}. Sign in again; if that fails too, use a client ID of your own and report the problem. | Use your own client ID…, **Sign in** |
| Signed out, a reason this window doesn't know (2026-12-15; a newer daemon) | warning | You're signed out | Asya Drive can't use the sign-in for {email} any more. Sign in to continue. | **Sign in** |
| Password store not answering (2026-12-15) | warning | Asya Drive can't reach your password store | Asya Drive keeps your sign-in in your system's password store, and it isn't answering. Try again, or log out and back in. | **Try again** |
| Password store can't encrypt (2026-12-15) | warning | Asya Drive can't use your password store | The password store running here only takes sign-ins sent unencrypted, which other programs could read on the way, so Asya Drive won't use it. Switch to one that encrypts them, such as GNOME Keyring, KWallet or KeePassXC. | **Try again** |
| No default keyring (2026-12-15) | warning | Asya Drive can't find your keyring | Your sign-in for {email} is kept in your password store's default keyring, and none is set. In the app that manages your passwords, make the keyring that holds it the default, then try again. | **Try again** |
| OneDrive replaced (2026-12-15; accounts with a folder only) | warning | Your OneDrive was replaced | {email} now has a different OneDrive from the one {path} syncs with; your organisation may have recreated it. Syncing stopped to keep your files safe. Nothing was deleted. | Open folder, **Sync with the new OneDrive…** |

The circle's fill is the matching tint (`successTint`, `accentTint`, `warningTint`; `subtle` for
muted states).

**Which password store row shows** (2026-12-15), from what the store answered when the daemon
last needed it (`crates/secrets`, ARCHITECTURE §8):

| The store answered | Row |
| --- | --- |
| no Secret Service runs and none can be started (`NoService`) | Password store missing |
| it went away, didn't answer within 25 seconds, refused, broke the protocol, the encrypted session failed, or another bus error (`ServiceVanished`, `TimedOut`, `Refused`, `Protocol`, `Crypto`, `Bus`); the daemon's own bus connection closed (`BusClosed`; the window then usually shows a connection page instead, §4.5) | Password store not answering |
| only unencrypted sessions (`EncryptionUnsupported`) | Password store can't encrypt |
| the keyring, or an item that may be ours, is locked (`Locked`); the store shows no keyring at all (`NoKeyring` with no collection: GNOME Keyring without one, or KeePassXC with its database closed, which looks the same) | Keyring locked (**Unlock** asks the store to unlock, or, with no keyring, to create one: KeePassXC then asks to open its database; a store that creates a new empty keyring has no sign-in in it, and the account then shows as signed out) |
| keyrings exist but none is the default (`NoKeyring` with collections) | No default keyring |

**Try again** on every one of these rows calls `CheckNow`; the daemon also tries again by itself
when a Secret Service appears on the bus or a collection changes.

**Signed out, and why.** Microsoft ending the sign-in (`sign_in_again`: expired, revoked, password
changed, consent withdrawn) and a saved sign-in that names another account when it is renewed
(`account_mismatch`, ARCHITECTURE §5) are the same state, `signed_out`, with the same action; only
the detail differs, so the user is not told Microsoft did something it didn't. The other account's
tokens are never used or stored; signing in again as {email} replaces the saved sign-in.

**The other reasons for "signed out"** (2026-12-15). The daemon sends one `reason` with
`signed_out` (ARCHITECTURE §4, "The interface in M1"); each has its own row above, because each
has its own fix:

| `reason` | Where it comes from | Row |
| --- | --- | --- |
| `ended` | Microsoft's `sign_in_again` at a renewal: expired, revoked, password changed, consent withdrawn | Signed out (with or without a folder) |
| `account_mismatch` | the renewed sign-in names another account | Signed out, saved sign-in of another account |
| `missing` | the password store answers, its default keyring is open, and it holds no sign-in for the account: deleted there (Seahorse, KWalletManager), or kept in a keyring that is no longer the default (Asya Drive reads only the default keyring, ARCHITECTURE §8). This is the store's answer, not Microsoft's, so the row never names Microsoft | Signed out, sign-in missing |
| `admin_consent_required` | Microsoft, at a renewal: the organisation now requires an administrator to approve the app | Signed out, the organisation must approve |
| `blocked_by_policy` | Microsoft, at a renewal: a Conditional Access or other policy refuses it | Signed out, blocked by policy |
| `permissions_not_granted` | Microsoft, at a renewal: the token no longer carries `Files.ReadWrite.All` or `User.Read` | Signed out, permissions withdrawn |
| `client_refused` | Microsoft, at a renewal: a lasting client error (`invalid_client`, `unauthorized_client`, another 4xx it does not document as temporary) | own client ID refused, or built-in client ID refused, by `AccountDetails`' `builtin_client_id` |
| anything else | a newer daemon | Signed out, a reason this window doesn't know |

- **With a folder** (M3 on), every one of these rows adds "Syncing has stopped; your files are
  safe." to its detail and **Open folder** as the first secondary button, as the first two do.
- **"{Organisation}"** is the organisation's display name the daemon stored with the account's
  identity (Graph's `organization.displayName`); without one the sentence starts "Your
  organisation" and "A rule of your organisation".
- **Copy a request for your administrator** copies the request of §7.3 with this account's client
  ID (built-in or its own) and the admin consent address the daemon built from fixed parts; toast
  "Request copied".
- **Copy details** copies the details text below; toast "Details copied".
- **Try again** (`missing`) calls `CheckNow`: the daemon reads the store again. It also reads it
  again by itself when a keyring is unlocked, created or changed and when a Secret Service appears
  (the same watch as the password store rows), and at start: the reason is never written to the
  account file, so a sign-in that comes back with its keyring clears it.
- **Sign in** opens the Sign in dialog below, with the account's current client ID. **Sign in with
  the built-in ID** opens the same dialog, which calls `SetClientId(account, none)` instead of
  `ReauthenticateAccount`: on success the account signs in with the built-in ID from then on.
  **Change client ID…** and **Use your own client ID…** open the dialog **Use your own client ID**
  of §9.4 for this account.
- **Report a problem** shows on the built-in client ID row only, as a quiet link beside **Show
  details** (§7.3's link): there the fault may be Asya Drive's own registration.

**Show details on the status header** (2026-12-15). Every row that comes from an error (every
signed-out row, the password store rows, no default keyring, OneDrive replaced) has a quiet **Show
details** expander (§12.16) under the detail line, as the sign-in error pages do (§7.3). Open, it
shows the details as plain, selectable text in a read-only box the width of the title column, at
most 12 lines tall before it scrolls, with a quiet **Copy details** under it. The text is the
daemon's (first line "Asya Drive error: {code}", then Microsoft's answer or the store's error, as
§7.3); the window adds nothing. When the daemon sends none (a newer reason without details, or an
older daemon), the expander is not shown. The expander is closed whenever the account page opens
or the state changes. The details come from the own-only call `AccountProblem` (§5.4), never from
the broadcast status, because Microsoft's messages are own-only (§4.5). The daemon keeps the
details with the reason in its account file (they hold no secret, §7.3), so they are still there
after a restart; `missing` is not kept (above), and its details are rebuilt at each check.

**Keyring locked, and why** (2026-12-15). "Waiting for your keyring" has two causes the user deals
with the same way: the daemon needs to read the sign-in and the keyring is locked (or the store
shows no keyring at all), or the daemon has a renewed sign-in from Microsoft that it must save and
the keyring is locked (ARCHITECTURE §4, "Background work never prompts"). Work the user did not
start never opens the store's unlock window: the daemon hands the store's prompt back unshown and
waits. **Unlock** (`UnlockKeyring`) is the user's own request, and only then does the store's
window appear; a sign-in or a sign-out that reaches the store releases the waiting work the same
way. While a renewed sign-in waits, the account works from the copy in memory (the storage figure
stays fresh) and the saved one is not lost: it is the one used if Asya Drive stops before the user
unlocks. One state and one sentence for both, because a second sentence would ask the user to
tell apart two things that need the same click.

**OneDrive replaced** (`drive_replaced`, 2026-12-15). The same person signed in (same user, and
tenant for work or school), but `/me/drive` is another drive: an organisation that deleted and
recreated the user's OneDrive. The daemon finds it on every start before any sync, on `CheckNow`
and when a sign-in renews the account (ARCHITECTURE §5).
- **An account with a folder** stops syncing, deletes nothing, and shows the row above; the sidebar
  reads "Needs attention". The daemon keeps checking: if the organisation restores the old OneDrive
  (the stored drive comes back), the state clears by itself and syncing resumes.
- **An account without a folder** (setup not finished, every account in M1) takes the new drive
  without asking: the daemon records the new drive in the account's identity and checks the
  storage again; nothing shows but the new figures. Nothing has synced, so nothing can be confused.
- **When it is found by the Sign in dialog** (§5.2's dialog, or the client ID dialog of §9.4), the
  sign-in was the same person, so its tokens are stored; the dialog closes without the "Signed in"
  toast, and the account page shows this state with focus on **Sync with the new OneDrive…**.
- **Adding an account** that is already added, with a new drive, shows "Already added" (§7.3) as
  always; the existing account's own check finds the new drive.

**Sync with the new OneDrive…** opens a dialog (`dialogWidth`) titled **Sync with the new
OneDrive?** — "Asya Drive will treat {path} as a new folder and merge it with the new OneDrive:
nothing is deleted on either side, and files that differ are both kept. The {n} files in it will
be uploaded to the new OneDrive. Folders you chose not to sync were on the old OneDrive, so every
folder syncs." (the upload sentence only when the folder holds files; the last sentence only when
folders were excluded) — **Cancel** (focused), **Sync with the new OneDrive**. The figures come
from `PrepareAdoptDrive`, whose token names the new drive; if the drive changed again before the
answer (restored, or replaced once more), the choice is refused, the dialog closes and the page
shows the current state. On success the account starts its first sync with the new drive (a fresh
base, ARCHITECTURE §6); toast "Syncing with the new OneDrive".

The circle and icon of the new rows: Signed out (both), saved sign-in of another account (both)
and a reason this window doesn't know `warningTint`, `log-in`; sign-in missing, the password store
rows and No default keyring `warningTint`, `key-round`; the organisation must approve, blocked by
policy, permissions withdrawn and both client ID rows `warningTint`, `shield-alert` (as their
sign-in error pages, §15.1); OneDrive replaced `warningTint`, `cloud-exclamation-point`.

**Which state shows** (2026-12-15) when several hold: the password store rows (missing, not
answering, can't encrypt, no default keyring), then keyring locked, then signed out, then OneDrive
replaced, before every other state but the two safety stops (Safety stop, OneDrive looks empty),
which stay on screen until the user answers them (but for §5.6, "Which state shows"): without the sign-in nothing else can be checked,
without the right drive nothing may sync, but a stop that says what was not deleted is never
hidden. **Try again** on the password store rows calls `CheckNow` (above). The rows "no folder
yet" replace "Signed out" and "Keyring locked" for an account without a folder, whose wording would
otherwise promise syncing and offer a folder that does not exist. Every signed-out row, whatever
its reason (2026-12-15), stands at the "signed out" level of this order; the daemon sends one
reason at a time, and `missing` only once the store answered with its default keyring open, so it
never hides a password store row or "Keyring locked".

Icons (Lucide, 2026-12-15, for the states M1 shows): `cloud` (not syncing yet, setup not
finished), `log-in` (signed out), `key-round` (keyring locked, password store missing, sign-in
missing), `shield-alert` (the organisation's and the client ID's signed-out rows).

**Sidebar state line** (`caption`, `muted`, never coloured): "OneDrive · up to date",
"OneDrive · syncing 3 files", "OneDrive · paused", "OneDrive · waiting for network",
"OneDrive · offline", "Needs attention" (safety stop, OneDrive looks empty, signed out, folder
missing, disk full, every password store row, no default keyring, OneDrive replaced), "OneDrive ·
waiting for keyring", "Setup not finished". The dot takes the state's colour from the table. The row's accessible name is "{name},
{provider}, {state}".

**Sign in** opens a dialog (`dialogWidthWide`) titled **Sign in to {account}** with the Waiting,
keyring and error states of §7.3, plus one more: if Microsoft returns a different account, the
dialog shows **That's a different account** — "You signed in as {other}. Sign in as {email} to
continue." — with **Try again**; the stored sign-in stays as it was and the other account's tokens
are discarded without being stored. On success the dialog closes and syncing resumes; toast
"Signed in". The same word, **Sign in**, is used on the account page, in this dialog and in the
notification (§11.1).

The dialog (2026-12-15) starts the sign-in as it opens, in its Waiting state: pressing **Sign in**
was the decision, so there is no second button to press. It uses the account's own client ID
(built-in or its own; changed only in Settings › Accounts, §9.4) and has no Advanced section.
**Cancel** (left; Esc) stops the attempt and closes the dialog; the error states have **Cancel**
and their own action. Closing the window while the dialog waits cancels the attempt too (the
sign-in id belongs to the window's connection). On success the account's storage is checked again
at once. If the window is not the active window when the sign-in succeeds, it asks for the
desktop's attention (`QWindow::alert`), as after adding an account (§7.3).

**Already signing in or out elsewhere** (2026-12-15). When `ReauthenticateAccount` or `SetClientId`
answers `Busy` (the account is signing in, or being signed out, from another Asya Drive window or
the command line), the dialog shows, in the layout of §7.3's errors with a `subtle` circle and
`log-in`: title **{account} is busy**, body "Another Asya Drive window or the command line is
signing in to this account or signing out of it. Finish or cancel it there, then try again.",
**Cancel**, **Try again** (primary), and **Show details** with "Asya Drive error: busy" and the
daemon's message. If the account was signed out meanwhile it leaves the sidebar and the dialog
closes with it (§15.2).

**Locate folder…** opens the desktop's folder chooser; the daemon checks the folder with the rules
of §7.4 and returns a check token bound to the folder's identity, then:
- the folder has the stored identity (file system id, inode, birth time): syncing resumes there;
  toast "Found {path}. Syncing again.";
- it is another folder: a dialog **Use this folder instead?** — "This isn't the folder Asya Drive
  synced before. Asya Drive will treat it as a new folder and merge it with OneDrive: nothing on
  OneDrive is deleted, and files that differ are both kept. Files deleted since the last sync may
  come back. The {n} files in it will be uploaded to OneDrive." (the last sentence only when it holds
  files; the one before it since 2026-12-22, §5.6) — **Cancel**, **Use this folder**. The
  daemon repeats every check when **Use this folder** sends the token back.

**Download again** opens a dialog **Download again into {path}?** — "Asya Drive creates this folder
again and downloads your chosen folders into it. If this folder is on a disk that isn't connected,
connect it instead." — **Cancel** (focused), **Download again**. The path is checked with the rules
of §7.4 first; the folder starts from an empty record of what was synced, so nothing is deleted on
OneDrive.

**Review** on "OneDrive looks empty" opens the remote-side safety stop (§6), where **Check again**
is the recommended action.

### 5.3 Banners

- Conflicts (info): "2 files changed in two places. Both copies were kept." · **Review**
- Files that can't sync (warning): "3 files can't sync." · **Review**. Only what is "To fix" counts
  (2026-12-22, §10.6).
- OneDrive full (warning, 2026-12-22, M4): "Your OneDrive is full, so {n} files wait to be uploaded.
  They're safe on this computer, and downloads go on. Free up space on OneDrive (its recycle bin
  counts too) or get more storage from Microsoft." · **Check again**. It leaves when the uploads go
  on. The files are not listed one by one.
- No usable trash (warning, 2026-12-22, M3): "Asya Drive can't use the trash on this disk, so {n}
  changes from OneDrive that would replace or remove files here are waiting. New files still
  arrive." · **Check again**, with **Show details**. Nothing is replaced or removed until the trash
  works.
- Little space (warning, 2026-12-22, M3; under 10 % of the disk or 2 GB free, as §8.4, and still
  syncing): "Only {free} is left on this disk." and, from 100 MB, "{size} is in the trash from
  Asya Drive; emptying the trash frees it." · **Check again**
- Live Photos (info, 2026-12-22, M3; news, see below): "OneDrive sent only the still picture of {n}
  Live Photos. The moving part is only on OneDrive, so don't delete them there if you want to keep
  it." · **Got it**
- Watch limit (info; M4): "Asya Drive looks for changes in this folder every 5 minutes instead of at
  once, because your system's limit on watched folders is reached. Nothing is missed, it only takes
  longer. To raise the limit, run:" (reworded 2026-12-22) then the command the daemon built in a
  read-only field, · **Copy**. The banner leaves by itself once the limit was raised. When
  following changes fails for another reason and a new try fails too, the banner is "Asya Drive looks
  for changes in this folder every 5 minutes, because it couldn't follow them as they happen." with
  **Show details**. The daemon names the limit that was reached
  (`fs.inotify.max_user_watches`, `fs.inotify.max_user_instances`, or both), each with an integer
  above the current value, in one command that writes one file with both lines (for a limit that
  was not reached, the larger of its current value and the one already in the file, so an earlier
  setting is never lost):
  `printf 'fs.inotify.max_user_watches=<integer>\nfs.inotify.max_user_instances=<integer>\n' | sudo tee /etc/sysctl.d/90-asya-drive.conf && sudo sysctl --system`

**Which banners show** (2026-12-22). At most two, in this order: OneDrive full, no usable trash,
little space, files that can't sync, conflicts, watch limit, news. When there are more, the rest
follow as links in one line under them (`small`): "Also: 2 files changed in two places". A banner
that is **news** (Live Photos) has **Got it**, which the daemon remembers for the account; it comes
back only when more such files arrive. So has the one about the first links to Google documents (§18.8,
2026-12-29). Files of which nothing waits to sync are not among those that "can't sync": `changed_in_trash`,
`link_deleted`, `link_in_trash`, `overtaken`, `took_along` and `left_drive` each have a banner of their own
after it, with the group's title and one sentence (2026-12-29). Every other banner stays while its cause does (§12.11).

### 5.4 What the daemon provides

| Kind | Name | Caller | Carries |
| --- | --- | --- | --- |
| property | `AccountStatus(account)` | any | `{state, detail_values, last_checked, transfers: [{name, done, size, queued}], more_transfers}`; with 2026-12-15's rows, `state` adds `no_default_keyring` and `drive_replaced`, `signed_out` carries `reason: ended\|account_mismatch\|missing\|admin_consent_required\|blocked_by_policy\|permissions_not_granted\|client_refused` (the last five added later that day), and `secret_store_missing` carries `reason: not_running\|not_answering\|no_encryption` (§5.2); the window reads an unknown reason as §5.2's "a reason this window doesn't know" |
| method | `AccountProblem(account)` (2026-12-15) | own | for the status header's **Show details** and the signed-out rows' buttons (§5.2): `{details?, organisation?, admin_consent_address?}`; `details` the text of §7.3 (first line "Asya Drive error: {code}") for every state that comes from an error, kept with the reason across restarts; `organisation` the stored display name (work or school accounts); `admin_consent_address` for `admin_consent_required` only, built from fixed parts (§7.3). Own-only: it carries Microsoft's messages (§4.5) |
| property | `AccountStorage(account)` | any | `{used?, total?, level: normal\|nearly_full\|full\|over\|no_limit, updated_at?, checking, last_error?: offline\|throttled\|provider\|needs_sign_in\|keyring_locked\|no_secret_store\|no_default_keyring\|drive_replaced}` (§5.5); `used` and `total` in bytes, `updated_at` the time of the last successful check; absent `used` means never checked |
| method | `Pause(account)`, `Resume(account)` | any | |
| method | `SyncAnyway(account)` | any | lets large transfers run on the metered network until the queue is empty |
| method | `CheckNow(account)` | any | F5, "Check again" and the storage card's "Try again": checks the sign-in and the storage too; ignored while a check runs and within 30 seconds of the last one |
| method | `UnlockKeyring()` | any | asks the Secret Service to unlock (its own prompt shows; one prompt at a time), or, when it shows no keyring at all, to create the default one (2026-12-15); never dismisses the prompt (§7.3); once it is unlocked, the work that waited without prompting (a renewed sign-in to save, sign-ins queued for deletion) goes on (2026-12-15, §5.2) |
| method | `ReauthenticateAccount(account)` | own | starts a sign-in as in §7.8; `Failed{DifferentAccount{other_email}}` when the canonical identity (Graph `/me` id, plus the tenant id for work or school, plus the `/me/drive` id and drive type) differs from the stored one; the other account's tokens are discarded, never stored. The same person with another drive (2026-12-15) is `Succeeded`: the tokens are stored and the account takes the `drive_replaced` state, or, without a folder, the new drive (§5.2). `Busy` (2026-12-15) when the account is signing in or being signed out already (§5.2, "Already signing in or out elsewhere") |
| method | `LocateSyncRoot(account, path)` | own | a `FolderCheck` as `CheckSyncRoot`'s (2026-12-29); `same` is the folder of before, and syncing goes on at once; another usable one comes with a `check_token` |
| method | `UseSyncRoot(account, check_token)` | own | after the dialog; the daemon repeats every check against the token's folder identity; answers a `SetupAnswer`, as `FinishSetup` (§7.8) |
| method | `DownloadAgain(account)` | own | re-checks the path, recreates it (0700), starts from an empty base |
| method | `ContinueWithFolder(account, files, more)` (2026-12-29) | own | **Go on with this folder…** (§5.6): the number of files the user was told of, and `more` when they were told that not all of them were counted; `changed` with a new check when either is another by now |
| method | `SyncRootStatus(account)`, `SyncProgress(account)` (2026-12-29) | any | the disk and the trash of the folder; what moves: counts, bytes left, the first transfers and how many more. Signal `SyncProgressChanged(account)` |
| method | `PrepareAdoptDrive(account)` (2026-12-15) | own | for **Sync with the new OneDrive…**: `{file_count, excluded_folders, drive_token, drive}`, `drive` a short name of it that stays the same (for the command line), the token naming the new drive and bound to the connection; `NotReplaced` when the account is not in that state |
| method | `AdoptReplacedDrive(account, drive_token)` (2026-12-15) | own | checks the drive again; `Ok` (the new drive is recorded, the exclusions dropped, a fresh base merged as ARCHITECTURE §6), `Changed` (the drive is no longer the one the token names; nothing done) |
| method | `Activity(account, before, limit)` | any | a page of entries `{id, kind, name?, folder, count, at, moved_from?, other_name?}`, newest first, those before the entry `before` (0: from the newest). By entry and not by offset (2026-12-29), which would skip or repeat rows as new ones join; signal `ActivityChanged(account)` |
| method | `WatchLimitCommand()` | any | the command of §5.3, integers filled in by the daemon |
| method | `OpenSyncRoot(account, activation_token)` | any | opens the folder through the OpenURI portal's `OpenFile` with the folder's fd; where the portal can't, as outside Flatpak, `org.freedesktop.FileManager1` (2026-12-22, as `crates/desktop` does it; before, `xdg-open`); the result as §5.8 |
| signal | `AccountChanged(account)` | | ids only; status, storage or details of that account changed |

### 5.5 The Storage card (2026-12-15)

What OneDrive reports for the account's drive (`quota` of `/me/drive`), refreshed by the daemon
when it starts, every 30 minutes, when the window starts showing the account (`ReportView`, §4.5)
and its figure is older than 5 minutes, after a sign-in, and on `CheckNow`. Microsoft's
`Retry-After` is obeyed.

**Layout**, top to bottom, `space2` apart: the label "Storage" (`caption` 600, `muted`); the
figure (`heading` at 600, tabular figures); the progress bar (§12.9) for the share used; the state
line, when there is one (`small`, `text`, with an `iconSmall` icon in the state's colour); the
freshness line, when there is one (`caption`, `muted`, with a quiet **Try again** at its right when
the cause is one a retry can fix).

**Levels** (decided by the daemon from Microsoft's `quota.state` and the figures; the window only
draws them):

| Level | When | Figure | Bar | State line |
| --- | --- | --- | --- | --- |
| Normal | under 90 % used | {used} of {total} used | `accent` | none |
| Almost full | 90 % or more used, or Microsoft says `nearing` or `critical` | {used} of {total} used | `warning` | `triangle-alert`: "Your OneDrive is almost full: {free} left." |
| Full | nothing left and not over, or Microsoft says `exceeded` while used is at most the total | {used} of {total} used | `danger`, full | `circle-alert`: "Your OneDrive is full. Free up space or get more storage from Microsoft to add files to it." |
| Over the limit | used is more than the total (after a smaller plan, for example) | {used} of {total} used | `danger`, full | `circle-alert`: "Your OneDrive is {over} over its limit. Free up space or get more storage from Microsoft to add files to it." |
| No limit reported | Microsoft gives no total, or 0 | {used} used | none | none; caption "Microsoft doesn't report a storage limit for this account." |

`{free}` is total minus used; `{over}` is used minus total. Sizes follow §14: used and `{free}`
are rounded down, the total to the nearest, `{over}` up, so "used" never reads as full before it
is, free space is never promised, and the amount to free up is never understated. No percentage is
written: the bar shows it, and OneDrive's own figure is the size.

**Not known yet, or not fresh:**

| Case | What shows |
| --- | --- |
| Never checked, checking | "Checking storage…" (`body`, `muted`) with a `spinnerSmall`, no bar |
| Never checked, the check failed | "Couldn't check your storage." (`body`, `text`), then the freshness line without its first sentence |
| Checked, the last check succeeded | the figure; no freshness line |
| Checked, the last check failed or cannot run | the last figure, and the freshness line "Last updated {when}. {reason}" |

Reasons (`last_error`): `offline` "You're offline." · `provider` "Microsoft didn't answer." ·
`throttled` "Microsoft asked Asya Drive to wait; it tries again by itself." · `needs_sign_in`,
`keyring_locked`, `no_secret_store`, and from 2026-12-15 `no_default_keyring` and
`drive_replaced` (the figure stays the old drive's until the user chooses): no reason (the status
header says it and offers the action), so the line is "Last updated {when}." alone. **Try again** shows for `offline` and `provider` only,
calls `CheckNow`, and reads "Checking…" (disabled) while `checking` is true. A routine refresh with
a figure on screen changes nothing visible until it ends.

`{when}` (§14): "just now" (under a minute), "{n} minutes ago", "{n} hours ago" (under a day),
"yesterday at {time}", then "on {d MMM} at {time}" ("on 12 Dec at 10:24"), with the year when it
is not this year. It is refreshed every minute while shown.

**When the background service can't say** (2026-12-29). A read of the storage that ends in an error
never leaves the card out: a missing card reads as "this account has no storage", and nobody can
act on it. Without a figure from before the card says "Couldn't read your storage."; with one, the
figure stays and the freshness line starts with "Last updated {when}.". The reason follows: "The
background service couldn't say." with **Try again**, which also calls `CheckNow`, or "The background
service is another version than this window." without it, since the same answer would come again.
The words are not those of a failed check at Microsoft ("Couldn't check your storage."): the fault
is on this computer, and local faults never blame Microsoft (§2).

**Accessibility.** The card is a group named "Storage". The bar has the role `ProgressBar`,
accessible name "Storage used", value text "{percent} percent" (rounded down; "less than 1
percent" above 0 and under 1; "full" for Full; "over the limit" for Over the limit), and the
figure and state line as its description. Changes of the figure are not announced; a change of
level to Almost full, Full or Over the limit is announced politely once.

The same figure, bar and lines appear in the Storage row of Settings › Accounts (§9.4), with the
figure in `body` 600.

### 5.6 The other states of a syncing account (2026-12-22)

Rows like those of §5.2, for an account with a folder. Codes are the daemon's (§17.4). Every one of
them leaves by itself when its cause does; **Check again** calls `CheckNow` and reads "Checking…"
while it runs. "Details" means **Show details** (§5.2).

**The folder on this computer** (`folder_problem` with a reason; `RootProblem` in `crates/local`,
`RootLost` in `crates/watch`). In all of them Asya Drive has deleted nothing, here or on OneDrive.

| Reason | Circle, icon | Title | Detail | Buttons |
| --- | --- | --- | --- | --- |
| `missing` | `warningTint`, `folder-x` | Your OneDrive folder is missing | {path} isn't there. If it's on a disk that isn't connected, connect it. Nothing was deleted on OneDrive. | Download again, **Locate folder…** (§5.2) |
| `disk_not_connected` (the folder's disk is known not to be there) | `subtle`, `hard-drive` | The disk with your OneDrive folder isn't connected | Syncing goes on by itself when you connect it. Nothing was deleted on OneDrive. | Locate folder…, **Check again** |
| `replaced` (also a marker of another folder, a link or a file in its place, or an unsuitable file system) | `warningTint`, `folder-x` | Another folder is in its place | What is at {path} isn't the folder Asya Drive synced. A disk may not be connected, or the folder may come from a backup. Nothing was changed in it or on OneDrive. | Use this folder…, **Locate folder…** |
| `other_time` (`Older`, `Newer`) | `warningTint`, `folder-x` | Your folder and Asya Drive's record don't match | {path} and what Asya Drive remembers of it are from different times, as after restoring a backup. Syncing stopped so that nothing is deleted by mistake. | Locate folder…, **Use this folder…** |
| `emptied` (the same folder, without its marker and without files) | `warningTint`, `folder-x` | Your OneDrive folder is empty | Everything in {path} is gone, so syncing stopped. Asya Drive deleted nothing on OneDrive. | Open folder, **Download again** |
| `unmarked` (the same folder, with files, without its marker) | `warningTint`, `folder-x` | Is this still your OneDrive folder? | The file Asya Drive knows {path} by, .asya-drive-root, was deleted. If this is the folder you have been syncing, go on with it. Nothing was changed. | Locate folder…, **Go on with this folder…** |
| `others_can_write` | `warningTint`, `shield-alert` | Other people can change your OneDrive folder | Other users of this computer can write to {path}, and what they put there would be uploaded as yours. In your file manager, open the folder's properties and let only you change it. | Open folder, **Check again** |
| `unreadable` | `warningTint`, `folder-x` | Asya Drive can't open your OneDrive folder | {You don't have permission to open {path}. \| The system reported an error when Asya Drive opened {path}.} Syncing waits, and nothing was deleted. | **Check again**; details |
| `read_only` | `warningTint`, `hard-drive` | Your OneDrive folder can't be changed | The disk with {path} is read-only at the moment; Linux does that after a disk error, for example. Syncing waits. | Open folder, **Check again** |

- **Use this folder…** opens §5.2's dialog **Use this folder instead?** for the folder at {path};
  its body gains, for every way into it, "Files deleted since the last sync may come back." (a merge
  can't know what was deleted). **Locate folder…** and **Download again** are §5.2's.
- **Download again** on `emptied` has its own body: "Asya Drive downloads your files into {path}
  again. If you also want them gone from OneDrive, delete them on OneDrive's website." The files are
  downloaded into the folder that is there; it is not created again.
- **Go on with this folder…** asks first, with what the folder holds now (`LocateSyncRoot` counts it): what
  was deleted in it since then is deleted on the service too, so an emptied or exchanged folder has to be
  noticed here. Title **Go on with {path}?** Body: "It holds {n} files now. If that looks like the folder you
  have been syncing, Asya Drive marks it again and goes on. What was deleted or changed in it since Asya
  Drive last looked is deleted or changed on OneDrive too; before many files are deleted, Asya Drive asks."
  Buttons **Cancel**, **Go on**. Above 100,000 it says "more than 100,000 files". When the number is another
  one by the time of the answer, the dialog asks again: "Something changed in the folder meanwhile: it holds
  {n} now." The safety limits (§6) apply all the same.
- A folder on a disk that isn't connected is never offered "Download again": it would fill the
  empty folder the disk belongs on.

**Space and trash**

| State | Circle, icon | Title | Detail | Buttons |
| --- | --- | --- | --- | --- |
| `disk_full` (`NoSpace`) | `warningTint`, `hard-drive` | Not enough disk space | Syncing waits: too little is free on the disk with {path}, and Asya Drive leaves the last of it to other programs. Nothing was deleted. When Asya Drive has put 100 MB or more in the trash of this disk, also: "{size} is in the trash from Asya Drive; emptying the trash frees it." | Choose folders… (from M5; before, Open folder), **Check again** |

It goes on by itself within a minute of space being there. No usable trash is a banner (§5.3), not a
state: everything else goes on.

**OneDrive and Asya Drive's record of it** (`TreeProblem` and `TreeNotice` of `FolderTreeStatus`)

| Problem | Circle, icon | Title | Detail | Buttons |
| --- | --- | --- | --- | --- |
| `changes_unreadable` | `subtle`, `clock` | Waiting to check OneDrive again | Asya Drive couldn't read Microsoft's list of changes to its end several times, so it waits before it asks again, at {time}. Your files stay as they are; changes sync after that. | Open folder, **Check now** |
| `listed_too_often` | `subtle`, `clock` | Waiting to check OneDrive again | OneDrive kept asking Asya Drive to list all your files from the start, so it waits before it does, until {time}. Your files stay as they are; changes sync after that. | Open folder, **Check now** |
| `throttled`, when the wait is over a minute | `subtle`, `clock` | Waiting for Microsoft | Microsoft asked Asya Drive to slow down. Syncing goes on by itself at {time}. | **Open folder** |
| `provider`, after 10 minutes | `subtle`, `cloud-off` | Waiting for Microsoft | Microsoft keeps answering with an error. Asya Drive tries again by itself; your files stay as they are. | Open folder, **Check again**; details |
| `drive_not_found` | `warningTint`, `cloud-exclamation-point` | Microsoft can't find your OneDrive | Microsoft says the OneDrive of {email} isn't there. That can pass; if it doesn't, {it may have been closed \| your organisation may have removed it}. Asya Drive deleted nothing on this computer and keeps checking. | Open folder, **Check again**; details |
| `database` | `warningTint`, `triangle-alert` | Asya Drive can't use its record of your files | It is a file on this computer; the disk may be full, or its folder not writable. Nothing syncs until Asya Drive can use it, and your files stay as they are. | Open folder, **Try again**; details |
| `database_newer` | `warningTint`, `triangle-alert` | This account needs a newer Asya Drive | A newer version of Asya Drive has synced it, and this one can't read what it left. Update Asya Drive to go on. Nothing was changed. | **Open folder** |
| a problem the window doesn't know | `warningTint`, `triangle-alert` | Syncing is waiting | Asya Drive ran into a problem it can't describe here. Your files stay as they are. | Open folder, **Check again**; details |

- `offline` is §5.2's Offline; `needs_sign_in` and the password store's are §5.2's rows.
- "{time}" is §7.3's ("10:24", "tomorrow at 10:24"), from `retry_at`; without one, "in a few hours"
  for the first two and "in a few minutes" for `throttled`.
- **Check now** ends a rest, at most once in 5 minutes. When it changes nothing within 3 seconds the
  toast says "Asya Drive checked a few minutes ago. It checks again at {time}."

**Setting up again** (`setup_again`, when `notice` is there and the account had a folder). Circle
`warningTint`, icon `folder`. Title **Check your folders to go on**. The detail begins by `notice`,
then "Your files here and on OneDrive were not touched. Check your folder and which folders you want,
and syncing goes on.":

| `notice` | First sentence |
| --- | --- |
| `replaced` | Asya Drive's record of this account couldn't be read, so it was set aside and a new one was started. |
| `lost`, or one the window doesn't know | Asya Drive's record of this account was gone, so a new one was started. |
| `exchanged` | Asya Drive's record of this account was replaced by another, such as an old copy from a backup. |

Button **Continue setup**: the Folder step (§7.4) with the folder of before proposed when the daemon
knows it, whose merge line says what will happen, then (from M5) Choose folders (§8). There the
folders that are not on this computer start unchecked, when the daemon can tell which, with the line
"Folders that aren't on this computer are unchecked. One you renamed, moved or added on {service} lately
can be among them. Check the ones you want." (2026-12-29). Only when the chosen folder is the account's
folder of before and was once in step; folders that are new or changed on the drive since then stay
checked. One renamed or moved on one side meanwhile can't be told apart and starts unchecked. When nothing
can be told everything stays checked and the line is left out. Finishing the
steps dismisses the notice. Nothing syncs before that. An account that had no folder shows nothing
of a notice; the window dismisses it.

**Which state shows**, after §5.2's order (safety stops, password store, keyring, signed out,
OneDrive replaced): `database_newer`, `database`, setting up again, the folder on this computer, disk
space, `drive_not_found`, Paused, Offline, the two rests, `throttled`, Metered, `provider`, Getting
ready, Syncing, Up to date. A safety stop gives way to `database_newer`, `database` and a problem with the
folder on this computer (2026-12-29): nobody can carry out an answer then, so the user first has to read
what to mend. The question stays and is shown again as soon as that is over. The tray icon and the
notifications follow the same order.

**Sidebar.** "Needs attention" with the `warning` dot for every row with `warningTint`; "Disk not
connected", "Waiting to check again" and "Waiting for Microsoft" with the `muted` dot; "Getting ready"
and "Syncing 3 files" with `accent`. When the account is up to date but files need fixing (§10.6),
"3 files can't sync" with the `warning` dot: a green dot would hide that a file never arrives.
When only files to review are there (2026-12-29, the six groups of §5.3 that have nothing left to sync):
"2 files to review" with the `warning` dot. Under **Up to date** in the header both are said, those that
can't sync first. When the numbers are absent the dot is `muted` and the header says "Files that can't sync
aren't known yet" (2026-12-29). The line has no "OneDrive · " (§15.11, §18.9).

### 5.7 What syncing looks like (2026-12-22)

| Phase | Circle, icon | Title | Detail |
| --- | --- | --- | --- |
| The first listing isn't complete (`complete` false) | `accentTint`, spinner | Getting ready | Listing what's in your OneDrive. A large one can take a few minutes. |
| Looking through or comparing the local files, over 3 seconds, nothing transferring | `accentTint`, spinner | Getting ready | Looking through the files in your folder. |
| Transfers run or wait | `accentTint`, `refresh-cw` | Syncing | see below |
| Only renames, moves, new folders or removals | `accentTint`, `refresh-cw` | Syncing | Applying {n} changes |
| Nothing to do | `successTint`, `cloud-check` | Up to date | Checked 2 minutes ago |

- **The detail while transferring**: "{n} files downloading · {size} left", "{n} files uploading ·
  {size} left", or "{n} downloading, {m} uploading · {size} left". {n} counts running and queued
  files. In "{size} left" sizes are rounded up (§14's "over"), so it never reads 0 before the end.
  While the size of a file on its way isn't known (2026-12-31), "{size} left" isn't there: the figure would
  leave that file out. Folders, moves and online-only files still to be made follow at the end: " · {n} changes to
  apply" (2026-12-31). A drive being added has thousands of them beside a few small downloads, and those alone read as
  if it were nearly done. `asya-drive-cli status` follows the same rules, and writes sizes as §14 does.
- **Waiting files** add nothing to the title. With only those left the state is Up to date and the
  detail reads "Checked 2 minutes ago · 2 files wait"; "2 files wait" is a link to their group
  (§10.6).
- **Calm changes.** Syncing shows once it has lasted 1 second and stays at least 1 second; the same
  holds between Syncing and Metered (2026-12-29). The
  Transfers card replaces the two cards once syncing has lasted 3 seconds, and the cards come back 1
  second after it ended. Figures change at most twice a second. If the focus was in a card that
  leaves, it goes to the header's primary button.
- **The Transfers card** (§5.1) lists running files first (uploads and downloads as they started),
  then queued ones. Its rows are not focusable; the card's accessible name is "Transfers", each bar's
  "{name}, downloading, {percent} percent". Progress is not announced; the state's title and detail
  are, once (polite), when the state changes, but not for Getting ready, Syncing, Metered and Up to
  date (2026-12-29).
- **Before the first sync ends** the Folder card's second line reads "{done} of {total} files are on
  this computer" while the total is known.
- **Activity** (§5.1): ten or more files of one kind, in one folder, in one sync make one row, "{n}
  files" over the folder, with the action. Its page lists the same rows. New action names: "Kept as a
  second copy" (an edit of a file OneDrive sends differently, §10.6), "Folder added".

### 5.8 When a folder or file can't be shown (2026-12-22)

**Open folder**, Ctrl+O and every **Show in folder** say nothing when they work. The button is busy
until the desktop answered, at most 2 seconds, then free again. When it fails (`NotShown` in
`crates/desktop`), a toast without Undo:

| Result | Toast |
| --- | --- |
| `Gone`, `NotAFolder` | {name} isn't there any more. |
| `Unreadable` | You don't have permission to open {name}. |
| `TimedOut` | Your desktop hasn't opened the folder yet. If nothing appears, try again. |
| `Failed` | Asya Drive couldn't open a file manager. The folder is {path}. · **Copy path** |
| `Cancelled` | none: the user closed the desktop's own question |

For the account's own folder `Gone` shows no toast: the daemon checks the folder and the page shows
§5.6's state.

## 6. The safety stop

A sub-page of the account, opened from **Review** or the notification. Layout, top to bottom,
`space5` between blocks:

1. **Header**: the `statusCircle` in `warningTint` with a shield icon in `warning`; `space4`; the
   title **Syncing stopped to keep your files safe** (`title`) and a paragraph (`body`, `textSoft`,
   `paragraphWidth`): "{n} files disappeared on this computer, most of them from **{folder}**. That
   is {percent} of the files in your OneDrive folder, far more than usual, so Asya Drive deleted
   nothing on OneDrive and is waiting for you."
2. **Two choice cards** side by side (`space4` apart; stacked in the narrow layout), padding
   `space4`, `space2` between their lines:
   - **Bring them back** (recommended: `successTint` fill, `successLine` border): `heading`, then
     "Download the {n} files from OneDrive into this folder again. Choose this if you did not mean
     to delete them, or a disk was not mounted." (`small`, `textSoft`), then primary **Restore {n}
     files**.
   - **Delete them on OneDrive too** (plain card): "They go to the OneDrive recycle bin, where they
     stay for up to 30 days. Choose this if you removed them on purpose." then secondary **Move to
     recycle bin**. For work and school accounts the sentence uses the number of days the daemon
     reports, or "where your organisation keeps them for a while" when it reports none.
3. **File list card** (`radiusCard`, 1 px `line`, no padding): a `subtle` header band
   (`tableHeaderHeight` + `space2`, padding `space4` sides) with "Files that would be deleted"
   (`small` 700) and the link **Review all {n}** at the right; then as many `rowHeightCompact` rows
   as fit (at least four): name (`small`, `text`), folder (`small`, `muted`, `columnFolder`), size
   (`small`, `muted`, `columnSize`, right-aligned). **Review all** opens the full list on its own
   page, sortable by name, folder and size.
4. **Footnote** (`caption`, `muted`), with the live values: "Asya Drive stops when one sync would
   delete more than {percent}% of the files in your OneDrive folder or more than {files} files.
   Change it in [Settings › Sync] (opens the Safety section). Esc closes, nothing changes."

**The remote-side variant** (files disappeared on OneDrive): paragraph "{n} files disappeared from
OneDrive, most of them from **{folder}**. That is {percent} of the files in your OneDrive folder,
far more than usual, so Asya Drive deleted nothing on this computer and is waiting for you.";
**Bring them back** — "Upload the {n} files from this computer to OneDrive again. Choose this if
they were deleted by mistake or on another device." — **Upload {n} files**; **Delete them here
too** — "They go to the trash on this computer. Choose this if you removed them on purpose." —
**Move to trash**.

**OneDrive suddenly looks empty** (reason `looks_empty`): title **Syncing stopped: OneDrive
suddenly looks empty**; paragraph "OneDrive answered as if your files were gone. That is usually a
passing fault at Microsoft's end, so Asya Drive deleted nothing on this computer and checks again
every few minutes." Instead of the two cards: primary **Check again** (recommended, focused) and,
below it, a plain card **Upload them again** — "Only if you know your OneDrive was emptied. The
{n} files on this computer are uploaded to OneDrive again." — secondary **Upload {n} files**.
Deleting the local copies is not offered (the daemon refuses `ApplyDeletions` for this reason).
Footnote: "Asya Drive always stops when OneDrive suddenly looks empty. Esc closes, nothing changes."

**The approval covers only what is listed.** The stop's set of files is frozen when the stop is
raised; deletions that arrive later wait for the next sync cycle and are checked against the
limits again, so a deletion still in progress cannot keep changing the page. The stop carries a
`stop_id` that changes only when that frozen set or the limits change. If it changed between
showing and choosing, the choice is refused, the page reloads and shows the line "The list
changed. Look at it again." above the cards; nothing is applied.

**The question stays until it is answered** (2026-12-29). Neither time nor a smaller number ends it: what was in the
list is never deleted without the user, also when most of it is back and the rest alone would be no reason to stop.
The page then lists what is left. It goes by itself only when none of the files would be deleted any more. The
first answer holds; the page takes no second one.

Focus starts on the page's heading (2026-12-29, §2); Esc goes back to the account page with nothing changed; the
page stays reachable from the header's **Review** until the user picks one. The choice is applied
at once (no Undo toast: both choices are themselves reversible, from the trash or the recycle bin)
and the account page shows the result.

**More cases** (2026-12-22):
- **Before the page can ask.** Asya Drive raises a stop only for files it is sure about; while it
  still asks OneDrive about some of them nothing is deleted, and the account page reads Syncing with
  the detail "Checking with OneDrive whether {n} files were really deleted".
- **Both sides at once.** The page shows the stop of this computer first and the other after it was
  answered, with the line "One more to look at." above the header. Nothing syncs until both are.
- **An answered stop** (2026-12-29) is in the list until the answer is carried out (`answered`), though the
  account's state is another one by then. The page stays open for it with the title "Your answer is being carried
  out" and "It is about the {n} files that disappeared on this computer. If OneDrive can't be reached now, it goes
  on as soon as it can.", without cards, files and footnote; the circle is `accentTint`. Then the account's page
  comes. A stop that still waits for the user is shown first.
  - If the background service restarts before that, the answer is lost and the stop is asked again, under "Asya
    Drive can't tell what became of your answer. Look at the list again before you go on."
  - What the user chooses meanwhile is taken and waits: "What you choose is done once your answer to the safety
    stop is carried out." on the page **Conflicts**, "2 folders are waiting to be removed from this computer until
    your answer to the safety stop is carried out." on the Folder card. Signed out, paused and offline are named
    first, as the user can act on them.
  - Nothing says that it is done but `SyncProgressChanged`, so the page asks again then, at most every 2 seconds,
    and once by itself 2 seconds after the stop is first seen as answered.
  - When the cards of the same stop come back, no answer is taken for half a second (`keyGuard`), as for a new stop.
- **A stop that leaves the list without an answer from this window** (2026-12-29) has ended, or nothing syncs the
  account now, as after a pause, and then it comes back. The window can't tell which, so the toast is true for both:
  "Syncing doesn't wait for this answer now. If it is still needed, Asya Drive asks again."
- **A problem of the folder or of the record** (`folder_problem`, `database`, `database_newer`) comes before the
  stop: the page gives way to the account's page, which says it (2026-12-29).
- **While the choice is applied** both buttons are disabled and the chosen one is busy; when the
  daemon can't be asked, the line "Nothing was changed. Try again." shows above the cards.
- **While an account only downloads** (one that hasn't agreed to both ways, §2) there is only the remote-side variant, and nothing can
  be uploaded. **Keep them here** (recommended) — "The {n} files stay on this computer and no longer
  sync. Choose this if they were deleted by mistake or on another device." — **Keep {n} files**;
  **Delete them here too** as above. "OneDrive suddenly looks empty" has **Check again** only.
- **Footnote** (2026-12-29): until Settings › Sync is there it ends before "Change it in".

| Kind | Name | Caller | Carries |
| --- | --- | --- | --- |
| property | `SafetyStop(account)` | any | `{stop_id, side: local\|remote, reason: limit\|looks_empty, count, percent, main_folder, limits: {percent, files}, retention_days?, choices, answered}` (`answered` with no `choices`: it is being carried out, 2026-12-29) |
| method | `SafetyStopFiles(account, stop_id, offset, limit ≤ 500, sort: name\|folder\|size)` | own | `[{name, folder, size}]` |
| method | `ResolveSafetyStop(account, stop_id, BringBack \| ApplyDeletions)` | own | `Ok`, `Changed` (the page reloads), `NotOffered` (`ApplyDeletions` for `looks_empty`); applies to exactly the files of that `stop_id` |

## 7. First run and adding an account

### 7.1 Layout

No sidebar on the first run (there is no account); when another account is added, the flow fills
the main pane and the sidebar stays, with "Add account" shown as selected.

```
┌───────────────────────────── main pane / window ──────────────────────────────┐
│                     column, max 480 px, centred, 64 px from the top           │
│                     STEP 1 OF 3        (caption, muted)                       │
│                     Title                                                     │
│                     Body                                                      │
│                     content (fields, tree card)                               │
│                                                                               │
├──────────────────────────── bottom bar, 1 px line on top ─────────────────────┤
│ Cancel setup (quiet)                          [secondary]   [primary]         │
└───────────────────────────────────────────────────────────────────────────────┘
```

The bottom bar has `space4` vertical and `space6` horizontal padding, `line` on top, and stays
pinned while the column scrolls. The welcome page has no step label and no bottom bar; it is
centred vertically (a status page, as both HIGs do for empty states).

Steps: **Sign in → Folder → Choose folders**. Before them comes the choice of the service, which is no
numbered step (§18.2, with its keys and those of Google's page). The step label ("Step {n} of {total}") shows only when
the flow has two steps or more (2026-12-15): M1's flow is Sign in alone (§15.3), so it has none.

| Page | Bottom bar left | Bottom bar right | Esc |
| --- | --- | --- | --- |
| Welcome | (no bar) | (no bar) | nothing |
| Sign in, ready | Cancel setup | — (the action is in the column) | Cancel setup |
| Sign in, waiting or keyring | Cancel setup | — (the page's own **Cancel** stops this attempt) | stop this attempt |
| Sign in, error pages | Cancel setup | — | Cancel setup |
| Folder | Cancel setup | Use another account, **Continue** | nothing |
| Choose folders | Cancel setup | Back, **Start syncing** | Back |

**Cancel setup** is on every page but the welcome page. Before sign-in succeeded it stops any
attempt and leaves the flow (the first run returns to the welcome page; otherwise the previous
account shows). After sign-in it removes the half-added account and its key from the password
store, then leaves the same way; no dialog, as no file exists yet; toast "Setup cancelled". **Use
another account** does the same removal and returns to Sign in (ready).

### 7.2 Welcome (first run only)

- App icon (`appIconLarge`), title **Welcome to Asya Drive**.
- Body: "Asya Drive keeps a folder on this computer in step with your OneDrive or Google Drive. It works
  quietly in the background. Anything Asya Drive removes goes to the trash or the recycle bin first."
- Primary button **Add account** (focused; Enter).
- Accessible name of the page: "Welcome to Asya Drive".

### 7.3 Sign in

**Ready.** Step "Step 1 of 3". Title **Sign in to OneDrive**. Body: "Personal, work and school
accounts all work. You sign in on Microsoft's own page in your browser; Asya Drive never sees your
password." Primary **Sign in with browser** (focused). Below it a collapsed expander **Advanced**
holding:

- Text field **Your own client ID** (placeholder `00000000-0000-0000-0000-000000000000`), help:
  "Only needed when your organisation blocks the built-in one. Leave it empty to use Asya Drive's.
  It applies to this account only. [How to create one]" (the link opens a read-only help variant of
  the client ID dialog of §9.4: the same list of Entra settings and the redirect address, with only
  a **Close** button, since there is no account yet to save it to).
- Invalid text shows "That isn't a client ID. It looks like 1a2b3c4d-1a2b-1a2b-1a2b-1a2b3c4d5e6f."
  and disables **Sign in with browser** until fixed or cleared.

Before the browser opens, the daemon checks the password store; if it is missing, not answering,
can't encrypt, has no default keyring, or is locked or without a keyring and stays so, the matching
state below shows instead, and no browser opens. The same states show if the store fails when the
sign-in is saved after the browser: on **Unlock your keyring** and **Set up your keyring** the
sign-in is saved once the keyring is open; on the error pages the new tokens are discarded and
**Try again** starts a new sign-in.

**Waiting.** Title **Continue in your browser**. Body: "A sign-in page from
login.microsoftonline.com opened in your browser. Come back here when you're done." A spinner
(accessible name "Waiting for sign-in"). Quiet button **Copy sign-in address** with the caption
"If no browser opened, paste the address into one." (toast "Address copied"; the clipboard entry is
marked secret, `x-kde-passwordManagerHint` = `secret`, so clipboard managers do not keep it in
their history). Secondary button
**Cancel** (Esc) stops this attempt and returns to Ready. When the browser could not be started at
all, the body reads "Asya Drive couldn't open a browser. Copy the sign-in address and paste it into
one." and the copy button is primary.

**Keyring locked.** Title **Unlock your keyring**. Body: "Asya Drive keeps your sign-in in your
system's password store, and it is locked. Unlock it in the window your desktop opened." Spinner,
**Cancel**. If the user dismisses the unlock prompt: title **The keyring is still locked**, body
"Asya Drive can't save your sign-in until it is unlocked.", **Try again** (primary), **Cancel**.

**No keyring yet** (2026-12-15; the store shows no keyring at all: GNOME Keyring before its first
keyring, KWallet without a wallet, KeePassXC with its database closed, which looks the same over
the bus). The daemon asks the store to create its default keyring at once (ARCHITECTURE §8), and
the store shows its own window: GNOME Keyring and KWallet ask for a new keyring's password,
KeePassXC asks to open or create its database. Title **Set up your keyring**. Body: "Asya Drive
keeps your sign-in in your system's password store, and it has no keyring open yet. Create one, or
unlock your existing one, in the window your desktop opened." Spinner (accessible name "Waiting for
your keyring"), **Cancel**. When the keyring exists, the flow goes on with no page of its own
(the browser opens, or the sign-in is saved). If the user closes the store's window: title **No
keyring is open**, body "Asya Drive can't save your sign-in until your password store has a keyring
open.", **Try again** (primary), **Cancel**. If the store then says it has keyrings but none is
the default, the "No default keyring" error below shows.

**Cancel while the desktop's window is open** (2026-12-15). Asya Drive never closes the window the
password store opened (it never sends `Prompt.Dismiss` for a prompt that was shown): GNOME Keyring
before version 51 crashes when an app dismisses its prompt, and takes the user's keyring down with
it (ARCHITECTURE §8). So **Cancel** on **Unlock your keyring** and **Set up your keyring** stops
Asya Drive waiting and returns to Ready, and the store's window stays until the user answers or closes
it there. Whatever they answer there still counts for the store (a keyring unlocked or created there
stays so), but this sign-in attempt is over: nothing of it is kept, and if the store saves the
sign-in after all, the daemon deletes it again. Under **Cancel** on both pages, one line (`caption`,
`muted`): "If you cancel, your desktop's window stays open; close it there." On GNOME the store's
window is a modal of the shell, so **Cancel** is usually reached only after it; on Plasma and with
KeePassXC it is a separate window. A second request while the window is open waits for it (one
prompt at a time, §4.5); a store other than GNOME Keyring may show a second window.

**Success.** No page of its own: the flow moves to the folder step, whose first line reads "Signed
in as {email} · {personal account | work or school account}". If the window is not the active
window at that moment (the user is still in the browser), it asks for the desktop's attention with
`QWindow::alert` (2026-12-15): GNOME shows "Asya Drive is ready", Plasma highlights the task. It
never tries to take focus by itself.

**The browser's reply page** (2026-12-15), served by the daemon's loopback listener once Microsoft
sends the browser back. A static page: no script, no image, no font or style from anywhere else
(headers `Content-Security-Policy: default-src 'none'; style-src 'sha256-…'` naming only the hash of the page's own style, ARCHITECTURE §5,
`Cache-Control: no-store`, `Referrer-Policy: no-referrer`), `<meta name="color-scheme"
content="light dark">`, the system's sans-serif font, a centred column 480 px wide, our `text`,
`muted` and `surface` colours for light and dark (`prefers-color-scheme`), HTML title "Asya Drive".

| Case | Heading | Text |
| --- | --- | --- |
| Signed in | You're signed in | You can close this tab and go back to Asya Drive. |
| Microsoft sent an error | Sign-in didn't finish | Go back to Asya Drive to see what happened and try again. Then, in `muted`: "Microsoft said: {error}: {error_description}" (HTML-escaped, cut to 1,000 characters) |

The page says nothing about the account: the window does, once the daemon has checked it.

**Errors.** Same layout: a `statusCircle` with the state's icon (warning or danger tint), a title,
a body, actions. A quiet **Show details** expander holds the error's details, in plain text,
selectable, with **Copy details**.

**Every error has a code and details** (2026-12-15). The daemon sends each failure with a stable
`code` (the same in every version: `crates/onedrive`'s `Error::code()` for Microsoft's side, the
daemon's own codes below for the password store and this computer) and a `details` text: for an
answer from Microsoft, Microsoft's code, `AADSTS` numbers, message, HTTP status, trace and
correlation ids and time; for anything else, what failed and the system's error. The window shows
`details` exactly, as plain text (§14); its first line is always "Asya Drive error: {code}", added
by the daemon, so a copied report names the case even when Microsoft's text is long or missing.
The daemon builds `details` from fields that are not meant to hold a secret (never a token, code,
verifier or address with a query). Microsoft's message is still text from outside, so the daemon
takes out of every `details` the secrets it holds at that moment, anything that looks like one, and
the characters that hide themselves or turn the direction of text (2026-12-22, ARCHITECTURE §4,
"The account file", which also says what this cannot recognise).

**Which row shows** for each `code` (2026-12-15):

| `code` | Row below |
| --- | --- |
| `no_secret_store` (with `reason`), `keyring_still_locked`, `no_keyring_open`, `no_default_keyring` | the password store rows; `keyring_still_locked` and `no_keyring_open` are the dismissed pages above |
| `admin_consent_required` | Organisation must approve |
| `blocked_by_policy` | Blocked by policy |
| `cancelled_by_user` | Cancelled in the browser |
| `timed_out` | Took too long |
| `offline` | Offline |
| `throttled` | Microsoft asked to wait |
| `permissions_not_granted` | Permissions missing |
| `already_added` | Already added (either row) |
| `different_account` | Different account |
| `no_drive` | No OneDrive |
| `invalid_response` | Unreadable answer |
| `local_failure` | Couldn't start |
| `provider_error` | Any other |
| `aborted` | none: the user cancelled here; the page returns to Ready |
| `sign_in_again`, `account_mismatch`, `drive_replaced` | none at sign-in: they come from a saved sign-in, and show on the account page (§5.2); `drive_replaced` from the Sign in dialog is a success there (§5.2) |
| `too_many_accounts` (2026-12-22: the call answered the D-Bus error `TooManyAccounts`, so no sign-in started) | Too many accounts |
| `too_many_sign_ins` (2026-12-22: the D-Bus error `TooManySignIns`, from `BeginSignIn`, `ReauthenticateAccount` or `SetClientId`; no sign-in started) | Too many sign-ins at once |
| `busy` (the D-Bus error `Busy`, only from the Sign in dialog of an existing account) | §5.2's "Already signing in or out elsewhere" |
| any code the window doesn't know (a newer daemon) | Any other, with the body "Asya Drive ran into a problem it can't describe here. The details below say what it was." |

Only `provider_error` uses the words "Microsoft answered with an error": a fault on this computer
or in the password store never says Microsoft did it.

| Error | Title | Body | Actions |
| --- | --- | --- | --- |
| No password store (`reason: not_running`) | Asya Drive needs a password store | To keep you signed in, Asya Drive stores a key in your system's password store (the Secret Service), and none is running. Install one of these, log out and back in, then try again: GNOME Keyring (`gnome-keyring`), KWallet (`kwalletd6`), or KeePassXC with its Secret Service integration turned on. | **Try again** |
| Password store not answering (`reason: not_answering`, 2026-12-15) | Asya Drive couldn't use your password store | Your system's password store didn't answer as expected, so Asya Drive couldn't save your sign-in. Try again; if it keeps happening, log out and back in. | **Try again** |
| Password store can't encrypt (`reason: no_encryption`, 2026-12-15) | Your password store can't take your sign-in safely | Asya Drive sends your sign-in to the password store only encrypted, and the one running here doesn't accept that: other programs could read an unencrypted one on its way. Use a password store that does, such as GNOME Keyring, KWallet or KeePassXC, then try again. | **Try again** |
| No default keyring (2026-12-15) | Choose a default keyring | Asya Drive saves your sign-in in your password store's default keyring, and none is set. In the app that manages your passwords, make one of your keyrings the default, then try again. | **Try again** |
| Organisation must approve | Your organisation has to approve Asya Drive | {Organisation} lets only approved apps reach work files. Ask your IT administrator to approve Asya Drive, or use a client ID of your own under Advanced. | **Copy a request for your administrator**, Try again; Advanced opens by itself |
| Blocked by policy | Your organisation blocked this sign-in | Its rules don't allow signing in from this app or this device. Your IT administrator can tell you why; the details below help them. | Copy details, **Try again**; Advanced opens by itself |
| Cancelled in the browser | Sign-in was cancelled | Nothing was changed. You can try again whenever you like. | **Try again** |
| Took too long (10 minutes) | Sign-in took too long | The sign-in page stopped waiting after 10 minutes. Start again to get a new one. | **Try again** |
| Offline | Can't reach Microsoft | Check your internet connection, then try again. | **Try again** |
| Already added | This account is already added | {email} already syncs to {path}. | **Show account** |
| Already added, setup not finished | This account is already added | {email} is already added; its setup isn't finished. | **Continue setup** |
| No OneDrive (work or school, 2026-12-15) | This account has no OneDrive yet | Microsoft creates a work or school OneDrive the first time it is opened. Open OneDrive on the web once with {email}, then try again. If your organisation doesn't give you OneDrive, your IT administrator can tell you. | **Try again** |
| Different account (signing in again only) | That's a different account | You signed in as {other}. Sign in as {email} to continue. | **Try again** |
| Microsoft asked to wait (2026-12-15; `Retry-After` longer than the 5 minutes Asya Drive waits by itself) | Microsoft asked Asya Drive to wait | Microsoft is handling too many requests and asked Asya Drive to wait before signing in. Try again after {time}. ("Try again in a few minutes." when Microsoft gave no time) | **Try again** |
| Permissions missing (2026-12-15) | Asya Drive didn't get the permissions it needs | The sign-in finished without permission to {what}. Try again and accept every permission Asya Drive asks for. If your organisation decides which permissions apps get, your IT administrator can grant them. | Copy details, **Try again** |
| Unreadable answer (2026-12-15) | Sign-in didn't work | Microsoft's answer wasn't what Asya Drive expected. Try again; if it happens again, copy the details and report the problem. | Copy details, Report a problem, **Try again** |
| Couldn't start (2026-12-15; `local_failure`) | Sign-in couldn't start | The problem is on this computer, not at Microsoft. Try again; if it happens again, copy the details and report the problem. | Copy details, Report a problem, **Try again** |
| Any other (`provider_error` only) | Sign-in didn't work | Microsoft answered with an error. The details below say what it was. | Copy details, **Try again** |
| Too many accounts (2026-12-15; `too_many_accounts`) | Asya Drive can't add more accounts | Asya Drive keeps at most 1,000 accounts, and that many are added. Sign out of one you no longer use, then try again. | **Try again** |
| Too many sign-ins at once (2026-12-15; `too_many_sign_ins`) | Too many sign-ins at once | Other Asya Drive windows or the command line are signing in right now. Finish or cancel one of those sign-ins, then try again. | **Try again** |

Neither "too many" row sends anything to Microsoft, and its details, made by the window since no
sign-in exists to carry them, read "Asya Drive error: too_many_accounts" or
"Asya Drive error: too_many_sign_ins" and the daemon's message. The limit is
the daemon's (ARCHITECTURE §4, the account file holds at most 1,000 accounts); nobody is expected
to reach it, so it is only said when it happens, not shown in advance.

"{time}" (2026-12-15) is when Microsoft's wait ends, rounded up to the minute, in the system's 12
or 24 hour clock: "10:24" today, "tomorrow at 10:24" otherwise (the wait is capped at a day,
ARCHITECTURE §5). **Try again** is not disabled before then: a new attempt is throttled on its
own, and Microsoft may have recovered.

"{what}" names the missing permissions in plain words, from the `missing` list the daemon sends:
`Files.ReadWrite.All` "read and change your files", `User.Read` "read your profile"; both: "read
and change your files, and read your profile". The scope names themselves are in the details.

**Report a problem** is a quiet link that opens the project's fixed issue address through the
OpenURI portal, as in Settings › About (§9.5); its tooltip and accessible description are the
address. It shows only on the two rows where the fault may be Asya Drive's own, and on the account
page's "built-in client ID refused" row (§5.2, 2026-12-15).

A locally caused failure (`local_failure`) comes from opening the sign-in listener, the random
number generator, or setting up the secure connection, all before the browser opens. Its details
read "What failed: {the crate's fixed sentence}", "System error: {error}" and the OS error number.

"{Organisation}" comes only from a structured field Microsoft returns (the organisation's display
name), never parsed out of an error message; without it the sentence starts "Your organisation".
The administrator request copied to the clipboard is plain text: "Please approve the app Asya Drive
(client ID {id}) for our organisation. It syncs OneDrive files on Linux and asks for: read and write
the user's files, read the user's profile, stay signed in. Approve it here: {admin consent
address}". The daemon builds that address from fixed parts only,
`https://login.microsoftonline.com/{tid}/adminconsent?client_id={id}`, with both the tenant id and
the client id validated as GUIDs; without a valid tenant id the request has no address and says
"Approve it in the Microsoft Entra admin center under Enterprise applications."

### 7.4 Folder

(Since 2026-12-30 this step also asks how files are kept, which changes its body and its space line: §20.2.)

Step "Step 2 of 3". Above the title, a line in `body` 600 with the account's avatar: "Signed in as
{email}", and under it "{personal account | work or school account}" (`caption`), so the user sees
which account the folder is for before anything syncs. This line is also a safety step, and it is
never skipped (2026-12-15): a program that watched the sign-in address could finish the sign-in with
its own account (the limit of loopback sign-in, ARCHITECTURE §5). An account gets a folder, and so
can upload anything, only through **Continue** on this step, after its address was shown here.
This holds for every way into the step (2026-12-15): the add-account flow, **Continue setup** on
the account page and **Continue setup** on "Already added" all land here, and the address shown is
the one the daemon read from Microsoft's Graph for the stored account, never text from the
browser. Signing in again (the Sign in dialog, a new client ID) needs no such step: the daemon
refuses any account but the stored one (§5.2), so the folder can only ever sync with the account
that was confirmed here. Until this step exists (M1, M2) no account has a folder and nothing can
upload; the new account's address is shown at once in the toast "Signed in as {email}" and on its
page's identity line (§15.3), so a sign-in finished by someone else's account is visible there and
can be removed with **Sign out**.

Title **Where should your files go?** Body: "Asya Drive keeps a copy of your OneDrive in this folder.",
and under it what syncing both ways means (§2, 2026-12-29).

Field **Folder**: an editable text field holding the proposed path (shown with `~` for the home
folder) and a secondary button **Choose…** that opens the desktop's folder chooser (FileChooser
portal; GNOME's or Plasma's own dialog). The daemon checks the path `checkDelay` after typing stops
and at once after **Choose…**; under the field one line shows the result:

| Result | Line (icon, colour) | Continue |
| --- | --- | --- |
| Checking | "Checking…" (spinner, `muted`) | disabled |
| New folder | "Asya Drive will create this folder, readable only by you." (`muted`) | enabled |
| Empty folder | "This folder is empty and ready." (success icon, `text`) | enabled |
| Holds files | Warning banner: "This folder already holds {n} files. They will be merged with your OneDrive: files that exist in both places and differ are both kept, and nothing is overwritten. The {n} files in it will be uploaded to OneDrive." When the count was ended (2026-12-22, `more`): "more than 100,000 files" and "The files in it will be uploaded to OneDrive." | enabled |
| Holds folders but no files (2026-12-22) | "This folder holds folders but no files. They will be merged with your OneDrive." (`muted`) | enabled |
| Link | "This is a link to {target}; Asya Drive will use {target}." (`muted`); then the target is checked | per target |
| Refused | the reason below (danger icon, `danger` text) | disabled |
| Couldn't be checked (2026-12-22, `Failed`) | "Asya Drive couldn't look at this folder." (danger icon, `danger` text) with **Try again** and **Show details** (the system's error) | disabled |

**Space** (2026-12-22). When the folder can be used, one more line under the result, from the same
check (`free_bytes`, and `needed_bytes`: what has to be downloaded at most; what is in the folder already is not taken off,
2026-12-29):

| Case | Line | Continue |
| --- | --- | --- |
| It fits | "Downloads {needed} · {free} free on this disk" (`muted`); "Downloads up to {needed}", here and below, for a folder that holds something | enabled |
| Tight (§8.4's limits) | Warning line: "Downloads {needed}, which leaves only {left} free on this disk." | enabled |
| It doesn't fit | Warning line: "Your OneDrive needs {needed} and only {free} is free on this disk. You can leave folders out in the next step." While there is no such step (M3, M4), an error line instead: "Your OneDrive needs {needed} and only {free} is free on this disk. Choose a folder on a bigger disk." | enabled; disabled in M3 and M4 |
| It doesn't fit, M3 and M4, and the folder holds something (2026-12-29) | Warning line: "Your OneDrive needs {needed} and only {free} is free on this disk. That is enough only if most of it is in this folder already; Asya Drive stops before the disk is full." | enabled |
| The size isn't known, because the first listing isn't complete | "Asya Drive is still listing your OneDrive, so its size isn't known yet. {free} is free on this disk." (`muted`); it changes into one of the others by itself | enabled |

| Refused because | Wording |
| --- | --- |
| It is the home folder | This is your home folder. Choose a folder inside it, such as ~/OneDrive. |
| It contains the home folder | This folder contains your home folder. Choose a folder inside your home folder. |
| Settings or programs (`$XDG_CONFIG_HOME`, `$XDG_DATA_HOME`, `$XDG_STATE_HOME`, `$XDG_CACHE_HOME`, `~/.local/bin`, `~/.var`, inside or around them) | This folder holds settings and programs. Files from the cloud placed here could change what runs when you log in, so Asya Drive won't sync here. |
| A hidden folder in home (`~/.*`) or inside one, also when it is reached through a link or is where a hidden name in home leads (2026-12-22: then the first sentence is "A hidden folder in your home folder leads here, where settings and programs live.") | This is a hidden folder, where settings and programs live. Files from the cloud placed here could change what runs on your computer, so Asya Drive won't sync here. |
| `~/bin` or a folder on `$PATH`, inside one, or containing one (the user's login `$PATH` from systemd's user environment, not the sandbox's; empty, relative, `/` and `$HOME` entries ignored) | This folder holds programs you can run by name. Files from the cloud placed here could run in their place, so Asya Drive won't sync here. |
| A temporary folder (`/tmp`, `/var/tmp`, `/dev/shm`, or inside one) | This is a temporary folder that the system empties. Choose a folder that stays. |
| Not owned by you | This folder belongs to another user. Choose a folder of your own. |
| A parent other users can write to (other than a root-owned folder with the sticky bit) | Other users can change a folder above this one, so they could swap it for another. Choose a folder inside your home folder. |
| Other users can write to it (2026-12-22, `OthersWrite`) | Other users of this computer can write to this folder, and what they put there would be uploaded as yours. Choose another folder, or let only you change this one in its properties in your file manager. |
| No usable trash for it (2026-12-22, `TrashProblem::NoneHere`) | Asya Drive removes and replaces files only through the trash, and this disk has none it can use. Choose a folder inside your home folder, or make a trash on this disk with this command, then try again: (read-only field with the command the daemon built, **Copy**; without a command the sentence ends at "home folder.") |
| In a Btrfs subvolume without a trash of its own (2026-12-22, `TrashProblem::Subvolume`) | Asya Drive removes and replaces files only through the trash, and files in this place (a Btrfs subvolume) can't be moved there. Choose another folder inside your home folder. |
| A link that leads nowhere (2026-12-22) | This is a link to a place that isn't there. |
| A file named .asya-drive-root in it isn't Asya Drive's (2026-12-22, `OtherMarker`) | This folder holds a file named .asya-drive-root that Asya Drive can't read, and it needs that name. Choose another folder, or move the file away. |
| Path not valid UTF-8, or longer than the system allows | Asya Drive can't use this path: its name isn't valid text, or it is too long. Choose another folder. |
| Keys (`~/.ssh`, `~/.gnupg`, inside or around them) | This folder holds your private keys. Asya Drive won't sync here: they would be uploaded, and files from the cloud could replace them. |
| A trash folder | This is a trash folder. Choose another one. |
| Asya Drive's own data | Asya Drive keeps its own data here. Choose another folder. |
| Same as another account | This folder is already synced for {account}. |
| Inside another account's folder | This folder is inside the folder of {account}. |
| Contains another account's folder | This folder contains the folder of {account}. |
| Network or virtual file system (NFS, SMB, sshfs, FUSE) | This folder is on a network or virtual drive ({fs}). Asya Drive can't see changes made to it from elsewhere, so it couldn't keep it safely in step. |
| FAT, exFAT, and since 2026-12-22 NTFS, OverlayFS, eCryptfs (`Unsuitable`) and a disk without the kinds of rename Asya Drive needs (`Unsupported`) | This disk uses {fs}, where Asya Drive can't sync safely. Choose a folder on a Linux disk (ext4, Btrfs or XFS). |
| Not writable | You can't write to this folder. |
| A file | This is a file, not a folder. |
| Not a full path | Enter a full path, such as ~/OneDrive. |
| Outside home in the Flatpak | Asya Drive can reach only your home folder. To use this place, run this command, then try again: (read-only field with the command the daemon built, **Copy**) |
| Outside home in the Flatpak, path can't be given safely | Asya Drive can reach only your home folder, and this path can't be given to Flatpak safely. Choose a folder whose name has no ' \ : or control characters, or one inside your home folder. |

When several reasons apply, the most specific one shows (keys before hidden folders, for example). A
reason the window doesn't know reads "Asya Drive can't use this folder. Choose another one."

The trash command (2026-12-22) is `sudo install -d -m 700 -o {uid} -g {gid} '{top}/.Trash-{uid}'`, `{top}`
being the top of that disk. The daemon builds it under the rules of the Flatpak command below, and
only for `NoneHere` on a disk that is not the one of the home folder.

The Flatpak command is `flatpak override --user --filesystem='{path}' io.github.dogusp.AsyaDrive`. The
daemon builds it only when the path is valid UTF-8, holds no `'`, `\`, `:` or control character,
and is a path on the host (not a portal document path); otherwise the second Flatpak line shows.

Every check runs in the daemon. `CheckSyncRoot` returns a **check token** bound to the folder's
identity (file system id, inode, birth time, or the parent's identity for a folder still to be
created). **Continue** sends the token back, and the daemon repeats every check before it creates or
uses anything; if the folder changed in between, the line under the field shows the new result and
the flow stays on this step. A new folder is created private (0700).

**Proposed path**: `~/OneDrive` for a personal account, `~/OneDrive - {organisation}` for work or
school. The organisation's name loses `/`, NUL, control characters, the bidirectional controls of
§14 and leading or trailing spaces; the whole folder name, including any " (2)" suffix, is cut to
at most 255 bytes at a character boundary. If the path belongs to another account, " (2)",
" (3)"… is added. A folder that exists but belongs to no account is proposed as is (the merge
banner explains it).

**Use another account** removes this sign-in and returns to Sign in. **Continue** (Enter) goes on.

**Continue** changes nothing: the folder is made at the end of the third step. When **Start syncing** fails
there (§7.5), that page stays and says "Asya
Drive couldn't finish the setup: something on this computer failed. Your files are as they were. Try
again; if it happens again, copy the details and report the problem." with **Show details**. A folder
that changed meanwhile leads back here, with its new result.

**Setting up again** (§5.6) shows the same page without the step label and without **Use another
account**, and with **Not now** in place of **Cancel setup**: this account had a folder, and is never
removed from here.

**Removing the sign-in** (Cancel setup, Use another account) asks nothing: its button is busy until it
is done. Only when the keyring is locked or it fails does the sign-out dialog of §9.4 show, with the
title "Couldn't remove {Account}" for a failure.

**The desktop's chooser**: the folder it gives goes into the field and is checked at once; closing it
changes nothing. Where it can't open, a toast says "Asya Drive couldn't open your desktop's folder
chooser. Type the path instead."

### 7.5 Choose folders (first run)

Step "Step 3 of 3". Title **Choose what to download**. Body: "Unchecked folders stay on OneDrive and
are not downloaded. You can change this later." Then the tree card of §8 (fills the remaining
height, at least `treeMinRows`), with **Select all** and **Clear** as quiet buttons above it, and
the summary line below it. Everything is checked at first.

When the chosen folder already holds files (a merge), a folder left unchecked that also exists
locally is not touched: what is on this computer under that name stays, is not uploaded, and is
listed under "Files that can't sync" (§10.1, "In a folder you don't sync").

The step doesn't wait for the first listing to end (2026-12-22, §8.5): **Start syncing** is enabled
from the start, since everything not unchecked syncs. When the folder can't be used any more at that
moment (`Changed`), the flow goes back to the Folder step, which shows the new result; the checked
and unchecked folders are kept.

**Start syncing** creates the account's folder, stores the choice and starts the first sync; the
account page opens with the toast "{Account} is ready. Your files are downloading to {path}." On
the first account only, start at login is turned on at this moment; in the Flatpak the Background
portal may show the desktop's own question.

### 7.6 Leaving the flow

- Cancel setup, Use another account and Esc: as the table in §7.1.
- Closing the window mid-flow keeps the account as "Setup not finished"; its row in the sidebar and
  its page's **Continue setup** resume at the folder step.

### 7.7 Accessibility and focus

Each step's page has the accessible name "Step {n} of 3: {title}", or only "{title}" when the
flow has a single step (§7.1). Focus lands on the primary
button on Sign in, on the folder field on Folder, on the first tree row on Choose folders. Refusal
and merge lines are linked to the field as its accessible description and announced when they
change (a polite live region).

### 7.8 What the daemon provides

| Kind | Name | Caller | Carries |
| --- | --- | --- | --- |
| property | `Accounts` | any | `[{id, name, provider, kind: personal\|work, email, state, setup_finished}]` in the order the accounts were added (the sidebar's order); empty means first run; a failure is never read as empty (2026-12-15, §4.5); announced by invalidation only, since it carries e-mail addresses (§4.5) |
| property | `Providers` | any | `[{id, display_name}]`; the provider step shows only with two or more |
| method | `CheckSecretStore()` | any | `Available \| Locked \| NoKeyring \| NoDefaultKeyring \| Missing{reason: not_running\|not_answering\|no_encryption}` (2026-12-15; `NoKeyring`: the daemon will ask the store to create one) |
| method | `BeginSignIn(provider, client_id?)` | own | a sign-in id; refuses a malformed client id; the client id is stored with the new account; the errors `TooManySignIns` when four sign-ins run already and `TooManyAccounts` when the accounts and the ones being added reach 1,000 (2026-12-22, §7.3) |
| method | `CancelSignIn(id)` | own | |
| signal | `SignInProgress(id, step)` | | `CheckingStore`, `WaitingForKeyring`, `CreatingKeyring` (2026-12-15: **Set up your keyring**), `BrowserOpened{host}`, `BrowserFailed`, `Succeeded{account_id}`, `Failed{error}` |
| method | `SignInAddress(id)` | own | the authorisation address for Copy (it holds the client id, PKCE challenge and state only; nothing pre-authenticated) |
| enum | `SignInError` (extended 2026-12-15) | | every variant is sent as `{code, details, …}`: `code` the stable code of §7.3's table, `details` the plain text for **Show details** (first line "Asya Drive error: {code}"). Variants: `NoSecretStore{reason: not_running\|not_answering\|no_encryption}` (`no_secret_store`), `KeyringStillLocked` (`keyring_still_locked`), `NoKeyringOpen` (`no_keyring_open`: the store's window to create one was closed), `NoDefaultKeyring` (`no_default_keyring`), `AdminConsentRequired{organisation?, admin_consent_address?}` (address built from fixed parts, §7.3), `BlockedByPolicy`, `CancelledByUser`, `TimedOut`, `Offline`, `Throttled{retry_at?}` (`throttled`; unix seconds, when Microsoft gave a time), `PermissionsNotGranted{missing: [scope]}`, `AlreadyAdded{account_id, path?}` (no path while setup isn't finished), `DifferentAccount{other_email}`, `NoDrive{email}` (a work or school account whose `/me/drive` does not exist yet; its tokens are discarded, never stored), `InvalidResponse` (`invalid_response`), `LocalFailure` (`local_failure`), `Provider` (`provider_error`; Microsoft's code and message are in `details`, shown as plain text). Codes not listed with a variant are the snake-case of its name (`admin_consent_required`, `blocked_by_policy`, `cancelled_by_user`, `timed_out`, `offline`, `permissions_not_granted`, `already_added`, `different_account`, `no_drive`). The window must accept a code it doesn't know (§7.3, "Which row shows") |
| method | `ProposedSyncRoot(account)` | own | the default path (§7.4) |
| method | `CheckSyncRoot(account, path)` | own | `New{check_token}`, `Empty{check_token}`, `HoldsFiles{count, check_token}`, `Link{target, then}`, `Refused{reason, detail, command?}`; `detail` is the other account's name or the file system type, `command` the Flatpak command. Since 2026-12-22 also `folders`, `more`, `free_bytes`, `disk_bytes`, `needed_bytes?` (absent until the size is known) with every result that can be used, the new reasons of §7.4 (`others_can_write`, `no_trash` with its `command?`, `trash_out_of_reach`, `dead_link`, `foreign_marker`), and `Failed{details}` |
| method | `FinishSetup(account, check_token, excluded_folder_ids)` | own | repeats every check, creates the folder (0700) if needed, stores the selection, starts the sync; `Changed{result}` when the folder no longer matches the token |
| method | `RemoveAccount(account)` | own | Cancel setup, Use another account (and Sign out, §9.7) |

## 8. Selective sync ("Choose folders")

Opened from the folder card's **Choose folders** link, Settings › Accounts, the disk-full state, or
the first run's last step (§7.5), which uses the same tree. For an account whose files download when they are
opened, §20.3 has other words (2026-12-30).

### 8.1 Layout

Sub-page in the main pane. Top: **Back**, caption "{Account} · {path}", title **Choose folders**,
body "Checked folders are kept on this computer. Unchecked folders stay on OneDrive only."
Then a card (`radiusCard`, 1 px `line`) taking the remaining height (at least `treeMinRows` rows),
containing:

- a header row (`tableHeaderHeight`, `subtle`, `caption` 600): **Folder** on the left, **Size** on
  the right;
- the fixed first row: a checked, disabled check box, "Files outside folders", `caption` "always
  kept · {n} files", size;
- the tree, scrolling inside the card.

Above the card at the right: quiet buttons **Select all** and **Clear**. Below the card, the
summary area, then the pinned bottom bar (as §7.1) with **Cancel** and **Apply** (primary; disabled
while nothing changed or while the choice does not fit).

Tree row (`treeRowHeight`): `treeIndent` per level · disclosure chevron (`iconSmall` in a
`disclosureTarget`; none for a folder without subfolders) · `checkBox` · `space2` · folder icon
(`iconSmall`, `muted`) · `space2` · name (`body`, middle-elided) · size (`caption`, `muted`,
`columnSize`, right-aligned, tabular figures). Selected row: `selected`; hover: `hoverOverlay`.

**Order and long lists** (2026-12-22). Folders are sorted by name without regard to capitals. The
daemon gives 500 at a time in byte order, so the window reads all of an opened folder before it shows
them; in a folder with more than 5,000 subfolders it keeps the daemon's order and reads on as the
user scrolls, ending in the row "Loading more…".

**What isn't synced yet** (2026-12-22). A folder someone shared with the user and a OneNote notebook
have a row at their place in the tree, without a check box, dimmed to `muted`, with their own icon
(`users`, `notebook`), and a `caption` after the name: "Shared folder · Asya Drive doesn't sync these
yet", "OneNote notebook · open it on the web". Anything else Asya Drive doesn't know reads "Asya Drive
can't sync this". They can be reached with the arrow keys; Space does nothing. They don't count in
sizes or totals, and nothing in them is ever changed.

### 8.2 The check boxes

- **Checked**: the folder and everything in it are kept on this computer, including subfolders
  created later.
- **Unchecked**: the folder stays on OneDrive only.
- **Partly checked** (a dash): some of its subfolders are unchecked. Clicking a partly checked box
  checks it fully; clicking a checked box unchecks it and all below.
- The model is a list of **excluded** folders: anything not excluded is kept, so new folders, at
  the top or inside any kept folder, sync by default.
- **What is stored** (2026-12-22): the topmost unchecked folders only. Checking a folder inside an
  unchecked one makes the folders above it partly checked and unchecks their other subfolders. The
  files directly in those folders, and subfolders added to them later, then come too: "partly" is
  never less than what the dash says.
- **Clear** unchecks every folder at the top level, **Select all** checks everything. At more than
  10,000 unchecked folders the last click is taken back and the summary says "At most 10,000 folders
  can be left out one by one. Uncheck the folder above them instead."

### 8.3 What unchecking does

The local copy of an unchecked folder goes to the trash and the folder stops syncing; OneDrive keeps
it. Right before trashing, the daemon compares each file with its OneDrive copy (hash); a file that
has no OneDrive copy or differs from it — skipped files, links, names OneDrive forbids, failed or
pending uploads — is **not** trashed: it stays where it is and is listed under "Files that can't
sync" (§10.1, "In a folder you don't sync"). Pending uploads are uploaded first where they can be.

**When it has to wait** (2026-12-22). Offline, signed out, with a full OneDrive or without a usable
trash the folder stays where it is and still counts as unchecked: nothing new comes into it, and it
is removed once its files are safely on OneDrive. The account page says so under the Folder card's
second line: "{n} folders are waiting to be removed from this computer." A file OneDrive sends
differently from what it stores (§10.6) doesn't count as safely on OneDrive: it stays and is listed.

### 8.4 Summary area

One line in `body`, live as boxes change, then more lines in `caption` when they help:

| Situation | First line | More |
| --- | --- | --- |
| First run | Downloads {size} · {free} free on this disk | |
| Nothing changed | No changes | {kept} of {total} folders are on this computer. |
| More selected | Downloads {size} more · {free} free on this disk | |
| Some unchecked | Removes {n} folders ({size}) from this computer | They stay on OneDrive. The copies on this computer go to the trash; empty it to get the space back. (The last clause since 2026-12-22: the trash is on the same disk.) |
| Both | Downloads {size} more and removes {n} folders ({size}) from this computer | As above. "Doesn't fit" counts without the space in the trash. |
| Working it out (2026-12-22) | Working out the sizes… (small spinner) | Apply stays enabled |
| Sizes not known yet, because the first listing isn't complete (2026-12-22) | {free} free on this disk | Asya Drive is still listing your OneDrive, so sizes aren't known yet. If the disk gets too full, Asya Drive stops and tells you. |
| New or changed files not uploaded yet in an unchecked folder | (as above) | Warning line: "{folder} has {n} new or changed files that aren't uploaded yet. Asya Drive uploads them first, then removes the folder." |
| Files in an unchecked folder that {service} doesn't get as they are: links, names it can't hold, refused files (2026-12-29: new files go up first, like changed ones) | (as above) | Line: "{n} files in {folder} stay on this computer: Asya Drive can't upload them to {service} as they are." |
| New or changed files in an unchecked folder of an account that only downloads (2026-12-29, the preview's `two_way` is false) | (as above) | Line: "{n} files in {folder} stay on this computer and no longer sync: this account only downloads." |
| Nothing goes by the last answer, but a folder is newly left out (2026-12-29) | Nothing on this computer has to change | **Apply** gives the 8 seconds all the same (§19.8) |
| Doesn't fit | Error banner: "Not enough space: {size} to download, {free} free. Uncheck some folders, or move the folder to a bigger disk." | Apply disabled |
| Tight (less than 10 % of the disk or 2 GB would be left) | Warning line: "This leaves only {left} free on this disk." | Apply enabled |

### 8.5 States of the tree

- **Loading the top level**: the card shows a centred spinner and "Loading your folders…".
- **Loading a subfolder** (on expand): one indented row with a small spinner, "Loading…".
- **Size not known yet**: the size column reads "…" with the accessible text "size not known yet".
- **Empty drive**: in the card, "Your OneDrive has no folders yet. Everything you add later will
  sync." **Start syncing** / **Apply** stay enabled.
- **Error (top level)**: in the card, "Couldn't load your folders." with **Try again**, and the
  reason in `caption`: "You're offline." / "Microsoft didn't answer. Try again in a minute."
- **Throttled**: in the card (or the row, for a subfolder), "Microsoft asked Asya Drive to slow down.
  Trying again in {n} seconds." with a countdown; it retries by itself, and **Try again** is
  disabled until the time is up.
- **Error (subfolder)**: an inline row "Couldn't load this folder · Try again".
- **Applied**: back to the account page; for removals, the toast "Removing {n} folders from this
  computer · Undo" (`undoGrace`, a pending change, §4.5). Afterwards the activity list shows
  "Removed from this computer (in the trash)" per folder. Only additions: toast "Downloading
  {size}" (no Undo; uncheck again to undo).
- **Still being listed for the first time** (2026-12-22; `FolderTreeStatus` without `complete`): what
  was found so far shows and grows in place, without moving the focus, the scroll position or a
  choice. Under the header row, one line (`caption`, `muted`, small spinner): "Still listing your
  OneDrive; more folders may appear." Nothing found yet (`TreeNotReady`) is "Loading the top level".
  Sizes read "…". Every box works.
- **Maybe out of date** (2026-12-22; `complete` without `up_to_date`): the same line reads "Checking
  for changes…" while `reading`; otherwise "As of {when}. {reason}" with {when} as §5.5, from
  `checked_at` (left out without one), and {reason}: `offline` "You're offline.", `throttled`
  "Microsoft asked Asya Drive to wait.", `provider`, `changes_unreadable`, `listed_too_often` and
  anything unknown "Asya Drive checks again by itself.", none for the rest. Everything can still be
  chosen: a choice names folders, not a moment.
- **Busy** (2026-12-22; the daemon answers `Busy`): the window asks again every second and shows
  what it showed. Only after 10 seconds the row or card reads "Asya Drive is busy with your files.
  Trying again…".
- **Asya Drive's record can't be read** (2026-12-22; `database`, `database_newer`): the card shows
  §5.6's title and detail, with **Try again** for the first; Apply is disabled.
- **Changed while the page is open** (2026-12-22). A folder that was renamed or moved shows its new
  place and keeps its choice; one that was deleted leaves. When the choice was changed elsewhere (the
  command line), the line "The folders were changed somewhere else." with **Show them** stands
  above the card, and **Apply** replaces that choice with this one. When Apply answers
  `UnknownFolder`, nothing was changed: the tree is read again and the line reads "A folder you
  changed isn't on OneDrive any more. Look at the list again, then apply."
- **Leaving with changes** (Back, Esc, Cancel): a dialog **Discard your folder changes?** — "The
  folders you checked or unchecked stay as they were." — **Keep editing**, **Discard**.

### 8.6 Keyboard

The tree is one tab stop; inside it the WAI-ARIA tree pattern, which GTK and Qt both follow:

| Key | Does |
| --- | --- |
| Up / Down | previous / next visible row |
| Right | expand; if expanded, go to the first child |
| Left | collapse; if collapsed, go to the parent |
| Home / End | first / last visible row |
| Space | toggle the row's check box |
| Enter | expand or collapse |
| * (asterisk) | expand all siblings |
| typing letters | jump to the next visible folder whose name starts with them |
| Ctrl+Enter | Apply (Start syncing on the first run) |
| Esc | Back (with the discard question when something changed) |

Tab order: Back → Select all → Clear → tree → Cancel → Apply.

### 8.7 Accessibility

Tree role `Tree`; rows `TreeItem` with `expandable`, `expanded`, `checkable`, `checked` and
`checkStateMixed`; name "{folder name}", description "{size}, {checked | not checked | partly
checked}, {n} subfolders". The summary area is a polite live region.

### 8.8 What the daemon provides

Rewritten 2026-12-22 to what `crates/ipc` has since M2 (signatures in its `src/lib.rs`, records in
`types.rs`). All answers are `a{sv}`; an absent key means "not known".

| Kind | Name and signature | Caller | What the page takes from it |
| --- | --- | --- | --- |
| method | `FolderTreeStatus(s account) → a{sv}` | any | `complete`, `up_to_date`, `reading`, `checked_at`, `problem` with `retry_at` (§8.5, §5.6), `notice` with `notice_at` (§5.6), `revision` |
| method | `FolderTreeSummary(s account) → a{sv}` | own | `folders`, `kept_folders` ("{kept} of {total} folders"), `files`, `kept_files`, `bytes`, `kept_bytes`, `unusable`, `revision`; the error `Busy` while the figures are of an earlier choice |
| method | `ListRemoteFolders(s account, s folder, s after_name, s after_id, u limit) → a{sv}` | own | `folder` empty for the top level; `id`, `path`, `excluded`, `files` and `file_bytes` (at the top level: the row "Files outside folders"), `contents{folders, files, bytes}`, `subfolders[{id, name, has_subfolders, excluded, contents}]`, `more`. At most 500 at a time, after the name and id of the last one |
| method | `FindRemoteFolder(s account, as path) → a{sv}` | own | not used by the window (the command line's paths) |
| method | `ListUnusableItems(s account, s after_id, u limit) → a{sv}` | own | for §10.6 |
| method | `Selection(s account) → a{sv}` | own (not "any", as planned: the ids say which private folders are left out) | `excluded`, the ids |
| method | `SetSelection(s account, as excluded) → ()` | own | replaces the choice whole, at once: for an account without a folder; at most 10,000 ids; `UnknownFolder` refuses all of it |
| method | `DismissTreeNotice(s account) → ()` | own | §5.6, "Setting up again" |
| signal | `FolderTreeChanged(s account)` | to all | the tree, its status **or the choice** changed (there is no signal of its own for the choice); at most about once a second. The page reads the status first and the open folders again only when `revision` moved |
| errors | `TreeNotReady`, `Busy`, `UnknownFolder` | | §8.5 |

**Still to come, with M5** (names indicative; §19.7 adds to it and wins where they differ):

| Kind | Name and signature | Caller | Carries |
| --- | --- | --- | --- |
| method | `PreviewSelection(s account, as excluded) → a{sv}` | own | `{download_bytes?, remove_folders, remove_bytes?, unuploaded: [{folder, count}], local_only: [{folder, count}], free_bytes, disk_bytes, fits?, tight?}`; the page asks 300 ms after the last click and drops an older answer |
| method | `ApplySelection(s account, as excluded, u grace) → s change` | own | for an account with a folder: a pending change (§4.5). A new member, since `SetSelection` keeps its signature |
| keys | in each of `subfolders` | own | `partly`: a folder below it is excluded (the dash). The window can't work it out: the ids in `Selection` don't say where those folders are |
| keys | in `ListRemoteFolders` | own | `others: [{id, name, kind: shared_folder\|notebook\|unknown}]` with its own paging: what §8.1 shows without a check box |

Sizes are Asya Drive's own sums of the files it lists (2026-12-22; earlier planned from the folder sizes
OneDrive states). They are absent until the drive was listed whole once and leave out what can't be
synced, so they may differ a little from what OneDrive's website shows; the page doesn't explain it.

## 9. Settings

### 9.1 Layout

A page in the main pane; the sidebar's **Settings** row is selected. Top: title **Settings**, then a
tab row: **General · Sync · Accounts · About** (Ctrl+PageUp / Ctrl+PageDown switch tabs; Left and
Right move within the tab row). Content scrolls; groups are cards, each with a `heading` above it;
each row is at least `settingsRowMin` high: label (`body` 600) and description (`caption`, `muted`)
on the left, the control on the right, padding `space4`, `divider` between rows. Esc goes back to
the account that was showing. Every change applies at once; the daemon stores settings.

All four tabs are shown (2026-12-29); Settings opens on General. A row whose setting the background
service doesn't have yet is left out. Ctrl+PageUp and Ctrl+PageDown from
inside a tab put the focus on the tab row, as the focused control goes with its tab.

**When the settings can't be read** (2026-12-29), General and Sync show, in place of their rows,
"Asya Drive can't read its settings." or, when the service is another version, "The background
service is another version and has no settings this window can read. It updates when you log out and
back in.", with **Try again** and **Show details**. **Quit** stays. While they are being read the
tab is empty.

### 9.2 General

| Row | Control | Description |
| --- | --- | --- |
| Start Asya Drive when you log in | Switch (on after the first account) | Keeps your files in step after you close this window. |
| Show in the system tray (macOS: Show in the menu bar) | Switch (on) | Where your desktop has a tray. The window and notifications always work. (macOS: only the second sentence) |
| Appearance | ComboBox: Follow system · Light · Dark | |
| Name of this computer in conflict copies | text field (default: the first label of the host name, such as "laptop") | Shown in the names of conflict copies, such as "Recipes (conflict, laptop, 2026-12-15).md". Other people who share the folder can see it. |
| Quit Asya Drive | Secondary button **Quit** | Stops syncing and closes this window until you open Asya Drive or log in again. |

If the desktop refuses start at login (Background portal), the switch goes back off and a line
under it reads "Your desktop didn't allow Asya Drive to start at login. You can allow it in your
desktop's settings for background apps."

**Every answer of the desktop** (2026-12-22, M6; `AutostartError` in `crates/desktop`). The line
stands under the switch (`caption`; `warning` icon where it says so) and stays until the switch is
used again or the state changes. Asya Drive syncs the same while it runs, whatever the answer.

| Answer | Switch | Line |
| --- | --- | --- |
| Asked, no answer yet | where it was, busy | after 2 seconds: "Waiting for your desktop's answer. It may be asking you in a window of its own." |
| `Denied` | off | the sentence above, `warning` |
| `Unanswered` (5 minutes) | where it was | Your desktop didn't answer. If it still asks, answer there and this changes by itself; otherwise try again. |
| `NotTurnedOff` | on | Asya Drive couldn't turn this off, because your desktop doesn't let it run in the background. Turn it off in your desktop's settings for background apps. |
| `OnForEveryone` | on, disabled | Turned on for every user of this computer by its administrator. |
| `Masked` | off, disabled | The service asya-drived is blocked (masked) on this computer, so it can't start by itself. |
| `Systemd` unavailable | off, disabled | This system has no systemd for your user, which Asya Drive needs to start at login. Open Asya Drive after you log in, or start asya-drived from your desktop's autostart settings. |
| `NotInstalled` | off, disabled | This is a development build. Start at login works once Asya Drive is installed. |
| `NotInstalled` on a Mac (2026-12-30: opened from the disk image, or where it was downloaded) | off, disabled | Asya Drive starts at login only from the Applications folder. Drag it there and open it from there. |
| `NoEffect`, `Portal`, anything unknown | where it was | This couldn't be changed. **Show details** · **Try again** |
| `Untold` (the desktop doesn't say) | what was last set | none |
| The daemon doesn't know whether it is on (2026-12-29) | not known (§12.5) | Asya Drive can't tell whether it starts when you log in. Turn this on to make sure. |

**The tray's line** (2026-12-29), while the switch is on: "Your desktop has no tray that shows it at
the moment.", or, while that is not known, "Asya Drive can't tell yet whether your desktop has a
tray."

There is no notification setting: GNOME and Plasma both let the user silence an app's
notifications in their own settings.

### 9.3 Sync

**Network**

| Row | Control | Description |
| --- | --- | --- |
| Pause large transfers on metered networks | Switch (on) | Files over 10 MB wait for an unmetered network. Small changes still sync. |
| Limit download speed | Switch (off) + number field "KB/s" (enabled when on, default 1000) | |
| Limit upload speed | Switch (off) + number field "KB/s" (default 500) | |

Number fields apply on Enter or when focus leaves; outside 10–1,000,000 they show "Enter a number
from 10 to 1,000,000." and keep the previous value. A KB is 1024 bytes. Accessible names "Download
limit, kilobytes per second" and "Upload limit, kilobytes per second".

**The line of the metered switch** (2026-12-29): "This network is metered now." while it is; "Your
system doesn't say whether this network is metered, so no file waits." while the switch is on and
nobody can tell.

**Safety** (the section the safety stop links to)

Description above the card: "When one sync would delete more than either of these, Asya Drive
deletes nothing and asks you first. It also always stops when your OneDrive folder itself
disappears (for example a disk that isn't connected) or OneDrive suddenly looks empty. These checks
can't be turned off."

| Row | Control | Description |
| --- | --- | --- |
| Share of your files | number field, "%", default 30, range 1–90 | of the files in your OneDrive folder |
| Number of files | number field, default 500, range 1–10,000 | in one sync |

Out of range: "Enter a number from 1 to 90." / "Enter a number from 1 to 10,000.", the previous
value kept. Quiet button **Restore defaults** under the card (toast "Safety limits restored ·
Undo", a pending change).

**Skipped files**

Description: "Files and folders matching these are neither uploaded nor downloaded. Nothing is
deleted: copies that already exist stay where they are, on this computer and on OneDrive."

**Ignoring is never a deletion.** A newly ignored item stays on both sides exactly as it is; Asya Drive
only stops syncing it. Removing a pattern makes matching files sync again, so they may be uploaded.

- One row per pattern: the pattern (plain text), an icon button **Remove** (accessible name
  "Remove {pattern}"). Removing shows the toast "Files matching {pattern} will sync again. ·
  Undo" (a pending change).
- Below: a text field (placeholder "Add a name or pattern, such as *.tmp or node_modules") and a
  secondary button **Add** (Enter adds). Invalid: "This pattern can't be used: {reason}."
  Duplicate: "This pattern is already in the list." Too long (over 1,024 bytes): "This pattern is
  too long." A line break is refused: "A pattern is one line." At 1,000 patterns the field is
  disabled with "The list is full: at most 1,000 patterns."
- A collapsed expander **Always skipped** lists the built-in patterns (editor temporary and lock
  files), read-only, with "Asya Drive always skips temporary and lock files of common editors."
- Pattern rules (under the field, `caption`): "`*` matches any characters, `?` one character, `**`
  any folders. A pattern without `/` matches a name anywhere; with `/` it matches a path from the
  top of the folder. End it with `/` to match folders only."
- Empty list: "No patterns yet. Only temporary and lock files are skipped."

### 9.4 Accounts

One card per account, in sidebar order. Card header: avatar, name (`heading`), "{email} ·
{personal account | work or school account}" (`caption`). Rows:

| Row | Control | Notes |
| --- | --- | --- |
| Name | text field | "Shown in the sidebar." Applies on Enter or focus out; spaces at the ends are trimmed. Empty: "Enter a name." Over 64 characters: "Use at most 64 characters." Control or text-direction characters: "A name can't contain control or text-direction characters." |
| Folder | the path, then secondary **Open** and **Move…** | |
| Folders on this computer | "{kept} of {total} folders", secondary **Choose folders…** | opens §8 |
| Files (2026-12-30) | how they are kept, secondary **Change…** | §20.4 |
| Storage | "{used} of {total} used" with a progress bar | |
| In the trash (2026-12-22, M3; shown from 1 MB) | "About {size}", secondary **Open trash** where the desktop can show it | "Older versions and removed files Asya Drive put there. Asya Drive never empties the trash; emptying it frees the space." |
| Advanced (expander) → Client ID | "Built-in" or this account's own ID, secondary **Change…** | per account |
| | danger quiet button **Sign out** at the card's foot | |

An account without a folder (2026-12-15) has no Folder and Folders on this computer rows; its
card holds Name, Storage, Advanced and Sign out. The Storage row shows what the Storage card does
(§5.5).

**Move…** opens the folder chooser to pick *where* the folder goes; the new path is the chosen
place plus the folder's current name ("Move ~/OneDrive into ~/Cloud" gives `~/Cloud/OneDrive`),
shown under the chooser's result before anything happens. The daemon checks it with the rules of
§7.4 (returning a check token, as there) and three more:
- the new path already exists: "{path} already exists. Choose another place.";
- the chosen place is the folder itself or inside it: "You can't move the folder into itself.";
- it is on another disk or another Btrfs subvolume (the rename fails with `EXDEV`): "Moving to
  another disk isn't possible yet. Sign out, add the account again and choose the new folder; your
  files stay where they are."
Otherwise the window sends the check token back, the daemon repeats every check, sync pauses, the
folder is renamed in one step (`renameat2` with `RENAME_NOREPLACE`), and sync resumes; toast "Moved
to {path}".

**Change client ID** (dialog, `dialogWidthWide`): title **Use your own client ID**. Body:
"Register an app in the Microsoft Entra admin center with these settings, then paste its
Application (client) ID below. It applies to {account} only." A list: "Supported account types:
accounts in any organizational directory and personal Microsoft accounts" · "Platform: Mobile and
desktop applications, redirect URI {redirect}" (the value the daemon uses, copyable) · "Allow
public client flows: Yes" · "API permissions (delegated): Files.ReadWrite.All, User.Read,
offline_access". Field **Application (client) ID** with the validation of §7.3. Caption: "You'll
sign in again with the new ID, as {email}. Until that works, Asya Drive keeps using the current
sign-in." (2026-12-15: the earlier "keeps syncing" promised syncing to accounts that have no folder.)
Buttons: quiet **Use the built-in ID** (left, shown when an own ID is set), **Cancel**, primary
**Save and sign in**. The sign-in then runs inside the dialog with the states of §7.3, including
"That's a different account"; the stored sign-in and ID are replaced only when the new sign-in
succeeds as the same account.

**Sign out** (dialog): title **Sign out of {account}?** Body: "Asya Drive stops syncing {path}. The
files stay on this computer and on OneDrive; nothing is deleted." For an account without a folder
(2026-12-15): "Asya Drive forgets this account and deletes its sign-in from your password store.
Nothing on OneDrive changes." When changes are waiting to
upload, a warning line: "{n} changes haven't been uploaded yet. They stay in the folder but won't
reach OneDrive." Buttons **Cancel** (focused), **Sign out** (danger). Signing out cancels the
account's pending changes (§4.5), stops any sign-in running for it, and deletes its key from the
password store. The only files it
removes are the engine's own unfinished temporary downloads: those recorded in its database whose
identity still matches the record. Nothing else in the folder is touched.

**Why a dialog and not Undo** (2026-12-15): settings values are undone from a toast, but signing
out deletes the sign-in from the password store at once, and getting it back takes the browser;
holding a deleted sign-in alive for an Undo window would keep a key the user asked to remove.
Nothing at Microsoft is revoked: Microsoft offers no per-app revocation for a public client, and
revoking sign-in sessions would sign the user out on every device. The key is deleted and the copy
in the daemon's memory zeroised.

**While it runs** the action button reads "Signing out…" and both buttons are disabled. When the
keyring is locked, the daemon asks the Secret Service to unlock it (one prompt at a time, §4.5) and
the dialog shows title **Unlock your keyring**, body "Asya Drive needs your keyring unlocked to delete
the sign-in. Unlock it in the window your desktop opened.", a spinner (accessible name "Waiting for
your keyring") and **Cancel**, which leaves the account as it was. Under **Cancel**, the line of
§7.3 (2026-12-15): "If you cancel, your desktop's window stays open; close it there." Asya Drive
never closes the store's window (§7.3), and what the user answers there still counts: a keyring
unlocked there stays unlocked, and a store that was asking to allow the deletion may still carry
it out; the account then stays and shows as signed out, and signing out again finishes it. A store
that shows no keyring at all (KeePassXC with its database closed) is handled the same way: the
daemon asks it to open one and the dialog shows these texts. When the keyring stays locked or
the password store can't be used, the dialog shows title **The sign-in couldn't be deleted**, body
"{Your keyring is still locked. | No password store is running. | Your password store isn't
answering. | Your password store has no default keyring.} Try again, or remove {account}
now: Asya Drive deletes its sign-in from the password store the next time it can reach it." (the
four sentences answer `KeyringStillLocked`, `NoSecretStore{not_running}`,
`NoSecretStore{not_answering}` and `NoDefaultKeyring`, §9.7). Buttons
**Cancel**, **Remove anyway** (quiet, danger), **Try again** (primary, focused). **Remove anyway**
removes the account at once and the daemon keeps the account's id on a list of sign-ins to delete,
which it works through whenever the store answers (at start, when a collection unlocks, when a
Secret Service appears); the key is never left without that entry. The list takes no new entry at
10,000 (2026-12-22): **Remove anyway** then ends in `failed`, nothing is removed, and the details
say the list is full. Giving up an older entry instead would leave its key behind unnoticed.

**When the keyring is open but holds no sign-in** (2026-12-22). The sign-out ends in `ok` and the
account leaves, as the user asked. The daemon cannot tell a sign-in deleted elsewhere from one in
another, closed keyring, so it puts the account on the same list and deletes the sign-in should
that keyring open. The entry has no end by age: Microsoft gives no lifetime for the sign-ins of
personal accounts, and a list that forgets would leave a working key behind (ARCHITECTURE §4). The
same goes for a sign-in the user may still let the password store save, at a window of its own left
open when a sign-in was cancelled: the sign-out is `ok`, and what that window saves later is
deleted again. The dialog and the toast say nothing of it: there is nothing for the user to do, and a
warning would be wrong most of the time.

**Every step and result of the dialog** (2026-12-15). `SignOut` returns an id at once; the dialog
then follows `SignOutProgress` (ARCHITECTURE §4, "The interface in M1"), which only this window's
connection receives:

| The daemon sends | The dialog shows | Buttons |
| --- | --- | --- |
| (the call returned an id; nothing else yet) | the confirmation, its action reading "Signing out…", both buttons disabled | — |
| `waiting_for_keyring` (the keyring is locked, or the store shows no keyring and was asked to open one) | **Unlock your keyring**, as above, spinner, the line under **Cancel** | **Cancel** (`CancelSignOut`) |
| `finished` `ok` | closes; **Afterwards** below | — |
| `finished` `keyring_still_locked` (the user dismissed or closed the store's window, or opened no keyring) | **The sign-in couldn't be deleted**, "Your keyring is still locked." | Cancel, Remove anyway, **Try again** |
| `finished` `no_secret_store` `not_running` / `not_answering` | **The sign-in couldn't be deleted**, "No password store is running." / "Your password store isn't answering." | Cancel, Remove anyway, **Try again** |
| `finished` `no_default_keyring` | **The sign-in couldn't be deleted**, "Your password store has no default keyring." | Cancel, Remove anyway, **Try again** |
| `finished` `cancelled` | closes, after the user's own **Cancel**; the account stays as it was, no toast | — |
| `finished` `failed` (the account list couldn't be saved; or, 2026-12-22, the list of sign-ins to delete is full, which the details say) | **Couldn't sign out of {account}**, "Nothing was changed: Asya Drive couldn't save its list of accounts on this computer, so {account} stays as it was. Try again; if it happens again, copy the details and report the problem." | Cancel, **Try again**; Report a problem beside Show details |
| `finished` with a result this window doesn't know (a newer daemon) | if the account has left `ListAccounts`, as `ok`; otherwise **Couldn't sign out of {account}**, "Asya Drive couldn't finish signing out. The details below say what it was." | Cancel, **Try again** |
| the call itself answers `Busy` (the account is being signed out already, from another Asya Drive window or the command line) | **{account} is busy**, "Another Asya Drive window or the command line is signing out of this account already. When it's done, the account leaves this list." | **Close** |

- **Try again** sends `SignOut` again with the same choice (`refuse`, or `defer` after **Remove
  anyway**); **Remove anyway** sends `defer`. A `failed` after **Remove anyway** shows the same
  "Couldn't sign out" state: nothing was removed and nothing queued.
- **Show details** (a quiet expander, §7.3) is on every state but the confirmation, the waiting
  state and `ok`. Its text is the daemon's `details` when it sends one (`failed` does: "Asya Drive
  error: local_failure" and what failed); otherwise the window writes "Asya Drive error: {result}"
  and, when there is one, "Reason: {reason}" on the next line (`keyring_still_locked`,
  `no_secret_store` with `not_running` or `not_answering`, `no_default_keyring`, `busy`), so a
  copied report names the case.
- A sign-out only removes: a `failed` result never leaves half an account (ARCHITECTURE §4,
  "Changes cut short"). Signing in again is not offered from this dialog.
- Focus: on **Try again** in the error states, on **Close** in the busy state, on **Cancel** while
  waiting. The new title and its first sentence are announced (polite).

**Afterwards** Settings › Accounts stays open: the card leaves, and focus moves to the next card's
Name field (the previous card's when it was the last). When no account is left, the welcome page
shows (§7.2), with focus on **Add account**. Toast "Signed out of {account}" in both cases.

The password store item of an account is labelled "Asya Drive: {service} sign-in for {email}"
(2026-12-15; the service's name 2026-12-29, §18.9), so the user can tell it apart in Seahorse or KWalletManager; its attributes are the
core's choice (ARCHITECTURE §8).

**Empty**: no accounts: "No accounts yet." with primary **Add account**.

### 9.5 About

- Asya Drive {version}, and how it was installed (`caption`; the words for each package are in §21.2). When the
  background service reports another version (an update while it kept running), one more
  `caption` line (2026-12-15): "The background service is version {version}. It updates when you
  log out and back in." Both versions follow the shape rule of §4.5.
- The card **Check for a new version** (2026-12-30): §21, which also has the words for each package.
- "Free software under the GNU GPL, version 3 or later. No ads, no tracking, no server of ours."
- Links: **Source code**, **Report a problem** (open the project's fixed addresses through the
  OpenURI portal; the address is the link's tooltip and accessible description), **Third-party
  licences** (a dialog listing bundled components and their licences: Qt, Inter, Lucide, the Rust
  crates).
- Group **Diagnostics**: row "Save diagnostics", description "An archive to attach to a problem
  report. You see what's in it before it's saved; Asya Drive never sends anything.", secondary
  **Save diagnostics…**.

**Save diagnostics** (dialog, `dialogWidthLarge`): title **Save diagnostics**; "Preparing…" with a
spinner while the daemon builds it; then "The archive holds:" and its files with sizes
(`version.txt`, `system.txt`, `settings.txt`, `accounts.txt`, `log.txt`), each expandable to a read-only,
scrollable plain-text preview. Check box **Include file, folder and account names**, off, with
"Adds file and folder names, account names, email addresses, the name of your organisation, and error
messages from your drive and your system. Helps when one file won't sync; anyone who gets the archive
can read them." Ticking it rebuilds the preview. Whatever else comes with the names one day is named here
first; a test in `crates/core/src/diagnostics/facts.rs` holds the list.

- **Names** (replaced by placeholders unless the box is ticked): file and folder names, sync folder
  paths (anywhere, in or outside home), account names, email addresses, organisations' names, the free-text
  messages of the providers and the system, ignore patterns, and conflict copy names.
- **Always replaced**, ticked or not: item, tenant and drive IDs, the ID and number of the user's own
  Google project, host names, this computer's name and network
  (and the conflict-copy name of §9.2), and your user name in paths. A final pass then removes
  anything shaped like a token or a pre-authenticated address (ARCHITECTURE §10), and a test
  plants a fake token in every source to prove the archive never holds it.
- **Never included**: environment variables, the machine id, the state database, and anything from
  the password store.
- The preview id is bound to the window's bus connection; only that window can save it. The daemon keeps
  the last two of a connection; saving an older one gives the error `UnknownCheck`: prepare it again.
- **Times** (2026-12-29), ticked or not: a line of the log says how long before the newest line it was
  logged, never the time of day.
- The daemon says what it left out (2026-12-29): a line of the log ends with "[left out: error, item]", so
  whoever reads the report can ask for it.

Buttons **Cancel**, primary **Save…** (the desktop's save dialog,
suggested name `asya-drive-diagnostics-{date}.tar.gz`). Toast "Diagnostics saved · Show in folder".

Decided while building the dialog (2026-12-29):

- **What is saved is what was on screen.** The focus starts on **Cancel** and Enter alone saves nothing.
  When the daemon doesn't hold the report any more, another one is shown first: "The report had to be
  prepared again and isn't saved yet. Look at it, then save it."
- **Ticking the box leaves everything where it is**: the focus, the files that are open and the report
  before, dimmed, until the new one is there. **Save…** waits for it. A report with names never shows
  without the tick.
- **A file is read line by line** (§12.19), as it can have thousands. It is one stop for the keyboard.
  Nothing in it can be selected: the archive is what is passed on.
- **The desktop asks where**, and asks before it replaces a file. Without its save dialog nothing can be
  saved, and the dialog says so, with details. The window opens the file, for its user alone if it is
  new; the daemon writes it. A place that can't be written to: "Asya Drive can't write there. Choose
  another place."
- **Closing the dialog** stops nothing that is being written; the toast says how it ended. Closed in the
  moment the file is opened, a new, empty file can stay: Asya Drive deletes nothing at a place the user
  chose.
- **Show in folder** shows the very file that was written, also when it was renamed since. In the Flatpak
  its folder has a path nobody chose, so that path is never shown.
- **Cancel closes the desktop's save dialog too** (through its request, as the portal has it): one that
  stays would ask for something nobody waits for.
- **A background service that goes away while it writes** leaves nobody who knows how it ended, so the
  toast says that Asya Drive can't tell whether the file is good.

### 9.6 Keyboard and accessibility

Tab order: tab row → controls in reading order. Each row's control takes the row's label as its
accessible name and the description as its accessible description. Switches use Qt's switch role
where the Qt version has one, otherwise check box. The tab row has role `PageTabList`.

### 9.7 What the daemon provides

| Kind | Name | Caller | Carries |
| --- | --- | --- | --- |
| property | `Settings` | any | `{start_at_login, show_tray, appearance, conflict_device_name, pause_on_metered, download_limit?, upload_limit?, safety_percent, safety_files, ignore_patterns}`, with change signals |
| method | `SetConflictDeviceName(name)` | own | 1–64 characters, trimmed, no `/`, control or text-direction characters (the errors of the account name field), and none of the characters OneDrive forbids in names (`" * : < > ? \ \|`), no trailing space or dot; the host-name default is cleaned the same way |
| method | `SetStartAtLogin(bool)` | any | `Ok` or one of §9.2's answers by its code (2026-12-22; before, only `RefusedByDesktop`), with `details`; a later answer arrives as a change of `Settings` |
| method | `SetShowTray`, `SetAppearance`, `SetPauseOnMetered`, `SetDownloadLimit(kbps?)`, `SetUploadLimit(kbps?)` | any | range-checked in the daemon |
| method | `SetSafetyLimits(percent, files)`, `RestoreSafetyDefaults(grace)` | own | 1–90 %, 1–10,000; the second returns a pending change id |
| method | `ValidateIgnorePattern(text)` | any | `Ok \| Invalid{reason} \| TooLong \| HasLineBreak \| ListFull` (at most 1,024 bytes, 1,000 patterns) |
| method | `AddIgnorePattern(text)` | own | the same checks |
| method | `RemoveIgnorePattern(text, grace)` | own | a pending change id |
| property | `BuiltinIgnorePatterns` | any | read-only list |
| method | `RenameAccount(account, name)` | own | 1–64 characters after trimming, no control or text-direction characters; `Invalid{reason}` with the wording of §9.4 |
| method | `CheckMoveTarget(account, parent_path)` | own | the results of `CheckSyncRoot` plus `TargetExists`, `IntoItself`; `Ok{target, check_token}` |
| method | `MoveSyncRoot(account, check_token)` | own | repeats every check; `Changed`, `OtherDisk` (`EXDEV`), `Ok` |
| method | `SetClientId(account, id?)` | own | starts a sign-in for that account; `DifferentAccount` as in §5.4; no `id` means the built-in one (also **Sign in with the built-in ID**, §5.2); the error `Busy` as `ReauthenticateAccount` (2026-12-15) |
| method | `SignOut(account, when_store_unreachable: refuse\|defer)` | own | cancels pending changes and any running sign-in for the account, deletes the key, removes only the engine's recorded temporary downloads whose identity matches. The account is marked "signing out" before the key is deleted and its record removed after, so a sign-out cut short finishes at the next start. With `refuse`: `Ok`, `KeyringStillLocked`, `NoSecretStore{reason: not_running\|not_answering}` or (2026-12-15) `NoDefaultKeyring` (nothing changed; the four sentences of §9.4). With `defer` (**Remove anyway**): `Ok` once the account is gone, its key deleted or queued for deletion (§9.4). With either (2026-12-15): `Cancelled` after `CancelSignOut`, `Failed` with `details` when the account file couldn't be written (nothing changed), and the error `Busy` when the account is being signed out already; the table "Every step and result of the dialog" in §9.4 |
| property | `AccountDetails(account)` | any | `{path?, kept_folders?, total_folders?, client_id: builtin\|own(id), unuploaded_changes?}`; the folder fields are absent while the account has no folder; storage is `AccountStorage` (§5.4) |
| property | `RedirectUri` | any | for the client ID help |
| method | `PrepareDiagnostics(include_names)` | own | a preview `{id, files: [{name, size, text}]}` |
| method | `SaveDiagnostics(preview_id, fd)` | own | the window passes the file the save dialog returned, a regular file open for writing; its content is replaced. `UnknownCheck`: not kept any more; `Failed`: it couldn't be written and is empty |
| method | `Quit()` | own | announces `Quitting`, then stops (§4.5) |
| property | `Version`, `InstallKind` | any | |

## 10. Conflicts and files that can't sync

### 10.1 Layout

Sub-page of an account, opened from the account page's banner, an activity row ("Conflict · both
kept"), or a notification. Top: **Back**, caption "{Account}", title **Conflicts**, body "These
files changed in two places. Both copies were kept; choose one only if you want to." At the right
of the title, secondary **Keep both for all** (marks every conflict reviewed; toast "Marked {n}
conflicts as reviewed · Undo").

One card per conflict, newest first:

```
┌ [file icon] Recipes.md                                   in Notes ────────────────┐
│ ┌ OneDrive version ─────────────────┐  ┌ This computer's version ──────────────┐ │
│ │ Recipes.md                         │  │ Recipes (conflict, laptop,            │ │
│ │ Changed 15 Dec 2026, 10:24 on      │  │   2026-12-15).md                      │ │
│ │   OneDrive                         │  │ Changed 15 Dec 2026, 10:21 on this    │ │
│ │ 12 KB                              │  │   computer                            │ │
│ │ [Show in folder]  Keep only this   │  │ 14 KB                                 │ │
│ └────────────────────────────────────┘  │ [Show in folder]  Keep only this      │ │
│                                          └───────────────────────────────────────┘ │
│                                                                   [Keep both]      │
└────────────────────────────────────────────────────────────────────────────────────┘
```

- Card title row: file icon, the original name (`heading`), "in {folder}" (`caption`).
- Two equal columns (stacked in the narrow layout), each a box with 1 px `line`, `radiusControl`,
  padding `space3`: label (`caption` 600, `muted`) **OneDrive version** / **This computer's
  version**; the name the copy has now (`body`, middle-elided); "Changed {date, time} on OneDrive"
  (2026-12-29; who changed it isn't known, and often it was the user on another device) and
  "Changed {date, time} on this computer" for the local copy; size. Buttons: secondary **Show in
  folder** (selects the file in the file manager), quiet **Keep only this**.
- **Asya Drive opens no file, only its folder** (2026-12-22; before, an **Open** button for files that
  are not programs): the user opens it from there, with the program and the warnings of their
  desktop.
- Card foot: secondary **Keep both** (marks this one reviewed; the card leaves the list).

**Files that can't sync** have a page of their own since 2026-12-22 (§10.6; before, a second section
of this one). The table gives the wording of each reason.

| Reason | Wording (then the fix as a second sentence) |
| --- | --- |
| Character OneDrive forbids | The name has a character OneDrive doesn't allow: {characters}. Rename it, and it will sync. |
| Name OneDrive forbids | OneDrive doesn't allow this name. Rename it, and it will sync. |
| Leading or trailing space | The name starts or ends with a space. Rename it, and it will sync. |
| Differs only in capitals | Another file here has the same name with different capitals: {other}. Rename one of them. |
| Not valid text | The name isn't valid text (not UTF-8). Rename it, and it will sync. |
| Symbolic link | Links aren't synced. The file it points to isn't affected. |
| Special file | Sockets, pipes and device files aren't synced. |
| In a folder you don't sync | It's in a folder you chose not to sync, so it stays only on this computer. Move it elsewhere, or check that folder in Choose folders. |
| Local folder named like an unsynced OneDrive folder | This folder has the same name as a OneDrive folder you chose not to sync, so it isn't uploaded. Rename it, or check that folder in Choose folders. |
| Name Asya Drive reserves | OneDrive has a name Asya Drive uses for its own temporary files. Rename it on OneDrive. |
| Name from OneDrive too long | The name on OneDrive is too long for Linux. Rename it on OneDrive. |
| Path too long | The folder path is too long for Linux. Move it higher up on OneDrive. |
| Name from OneDrive not allowed here | The name on OneDrive can't exist on Linux ({detail}). Rename it on OneDrive. |
| Trash refused | It couldn't be moved to the trash, so it was left in place. Delete it yourself if you meant to. |
| Unreadable | You don't have permission to read it. |

### 10.2 Actions and what they do

- **Keep both**: nothing moves; the conflict is marked reviewed. This is the default: a conflict
  that is never reviewed is still safe.
- **Keep only this** on the OneDrive version: the local conflict copy goes to the trash, and its
  uploaded twin on OneDrive goes to the recycle bin. Toast: "Kept the OneDrive version. The other
  copy is going to the trash and the OneDrive recycle bin. · Undo".
- **Keep only this** on this computer's version: the conflict copy takes the original name (so
  OneDrive records it as a new version of the same file, keeping its history); the file it replaces
  goes to the trash, and the conflict copy's twin on OneDrive goes to the recycle bin. Toast: "Kept
  this computer's version under the original name. The OneDrive version is going to the trash, and stays on
  OneDrive as an earlier version of the file. · Undo" (2026-12-29; what goes to the bin there is the second
  copy of the version that stays, so naming the bin sent the user to the wrong file). When the copy was not
  uploaded: "The other copy is going to the trash."
- All three are pending changes (§4.5); nothing changes before the grace ends.
- Each conflict carries a **generation** (each local copy's identity, size and modification time,
  and the OneDrive copy's eTag). The action sends the generation it was shown; the daemon checks it
  when the action is sent **and again when the grace period ends**. If either copy changed, the
  action is refused, nothing moves, the line "This file changed since it was listed. Look at it
  again." shows on the card, and the card refreshes.
- If the trash refuses the copy that should go, both copies stay, the conflict stays in the list
  with the line "The other copy couldn't be moved to the trash, so both are still here." (2026-12-29: not
  under "Files that can't sync" as well, as both copies do sync.)
- **While changes only come from the drive** (2026-12-29), only **Keep only this** on the drive's version is offered,
  and only for a copy that isn't on the drive: anything else would need a change there.
- **When it couldn't be done after the seconds were over** (2026-12-29), the card stays and says why: the line above, or
  "This file changed since it was listed. Look at it again."
- **When the choice before is being done already** (2026-12-29), a new one, also **Keep both**, is refused (`under_way`):
  "The version you chose before is already being kept, so this can't be changed any more." No file changed, so the
  line above would be wrong.

### 10.3 States

- **Loading**: a spinner in place of the list.
- **Empty**: icon, **No conflicts**, "When a file changes in two places, Asya Drive keeps both copies
  and lists them here."
- **Not all can be listed** (2026-12-29): a conflict of which a file was moved while the account doesn't sync has no
  card until Asya Drive finds the file. A line below the cards, and in place of the empty state's text when there
  is no card, says so, as the status counts it: "1 more file changed in two places and can't be listed now: one of
  its versions isn't where it was. It is listed when Asya Drive finds it again{, once syncing is resumed}." The number
  is that of the whole list, also when it is so long that the window no longer holds its beginning.
- **Error**: "Couldn't read the list of conflicts." with **Try again**.

Decided while building (2026-12-29):

- **How far it is stands on the card**, in a line above its foot: "Keeping only the OneDrive version." during the
  seconds, without buttons, as **Undo** is the way back; then "Keeping only the OneDrive version. The other copy
  is going to the trash and the OneDrive recycle bin." until it is done. **Keep both** stays there meanwhile: it
  takes the choice back while nothing of it was begun, and `under_way` says when it is too late.
- **Every choice has the 8 seconds**, whatever the numbers, as choosing folders. Those of **Keep both** and **Keep
  both for all** leave the list at once and come back with **Undo**. Another choice makes the one that waits.
- **A choice carries the versions the user has seen.** When a card is read again, its new generation counts only
  after half a second (`keyGuard`) without another change. A click before that still carries the old one, so the
  background service refuses it and the card says why. That is better than swallowing the click: the user gets an
  answer, and a file that keeps changing is never decided by chance.
- **Rows that move under the pointer**: for half a second after a row on screen has left its place no click on a
  row's button counts, here and under "Files that can't sync", as it may be meant for the row that was there
  before; a screen reader is told that the list has changed. In a list that never rests clicks count again after
  `guardMost` (2 seconds), but for the buttons that can lose the wrong file: **Move document to trash** in a file's
  row and **Keep only this**. They wait for the rest, and a toast says "The list has just changed. Look at it
  again." Keys always count: they are for the button that has the focus, and the page never gives
  it to a button that decides something.
- **While Keep both for all reads the list** no card takes a choice: its buttons are dimmed and say "Waits until
  both are kept for all". Otherwise the choice would lose its seconds. Leaving the page meanwhile gives it up, with
  a toast.
- **The button with the focus is always in view**, clear of a toast, also where a card is taller than the page. One the user has scrolled away from stays there when a toast comes or
  the window gets another height.
- **Keep both for all** is for all up to the newest card that was there: the window reads the rest of the ids first.
  One that came since, one that is being decided and one that can't be listed stay.
- **What keeps a choice from being done** (`waits_for`) stands under the title: "What you choose is done once you
  resume."
- **What wasn't done is said on the card** while it shows, else in a toast with **Review**.
- **An activity row "Conflict · both kept"** opens this page while there are conflicts, else it shows the file. The
  rows of a decided one say "Conflict · kept the version of OneDrive" and "Conflict · kept this computer's
  version".
- **The sidebar says nothing of conflicts**: both copies are safe, so nothing needs attention.

### 10.4 Keyboard and accessibility

Each card is a group (accessible name "Conflict: {name} in {folder}"); Tab moves through Show in
folder, Keep only this (OneDrive), Show in folder, Keep only this (this computer), Keep both, then
the page's other controls. Up and Down move between cards, and only the current card's buttons are stops for Tab
(2026-12-29, as in §10.6): the list can have thousands of cards, of which only those in sight are made, and Tab
could neither pass them nor come to the ones that aren't. The card itself is the stop where the arrow keys land. The buttons' accessible names carry the side: "Show
the OneDrive version in its folder",
"Keep only the OneDrive version", and so on. Ctrl+Z undoes while the toast shows.

### 10.5 What the daemon provides

| Kind | Name | Caller | Carries |
| --- | --- | --- | --- |
| method | `Conflicts(account, before, limit)` (2026-12-29) | own | `{conflicts: [{id, generation, remote: {folder, name, size, modified_at}, local: {the same}, uploaded, happened_at, offers: [remote\|local], under_way?, trouble?: changed\|trash_refused}], next?, not_found, waits_for?}`: those not reviewed, the newest first. Who changed the drive's version isn't known yet, so the card says only where it was changed. `not_found`: how many more there are whose files aren't where they were (§10.3); the sum over the pages |
| method | `ReviewConflict(account, conflict, grace)`, `ReviewConflicts(account, conflicts, grace)` (2026-12-29) | own | **Keep both** and **Mark all as reviewed**: a pending change (§4.5), `conflicts` the ids of the cards that were shown, 1 to 10,000: one that couldn't be shown is never marked unseen. Own, as they hide something from the user. Without a generation: nothing moves, so nothing is gained by refusing |
| method | `KeepConflictVersion(account, conflict, generation, remote\|local, grace)` (2026-12-29) | own | `{result, change?, count, waits_for?}`; `result` is `waiting`, `applied`, `changed`, `not_offered`, `under_way`, `folder_problem`, `safety_stop`, `setting_up` or `drive_replaced`. When the grace ends `PendingChangeFinished` says `applied`, `changed`, `not_offered`, `under_way` or `failed` |
| method | `SyncIssues(account)` (2026-12-22, replaces `Unsyncable`) | any | `{groups: [{group, class: fix\|waiting\|info, count, oldest_at?, retry_at?}]}`: counts only, no names |
| method | `SyncIssueItems(account, group, after?, limit ≤ 500)` | own | `{items: [{id, name, folder, reason, detail?, local: bool, since, retry_at?}], more}` (own: it names files that exist only on OneDrive); includes what `ListUnusableItems` lists |
| method | `RetrySyncIssues(account, group)` | any | tries the group's files in the next cycle; never sooner than Microsoft allows. `NotSyncing` when nothing syncs the account (2026-12-29, as for the answers of §18.8) |
| method | `DismissSyncIssues(account, group)` | own | for "Only on this computer" and the Live Photos banner; back when a new file joins |
| method | `DismissNotices(account, group, until)` (2026-12-29; `DismissTrashNotices` is the same for `changed_in_trash` alone) | own | **Got it** on a group that is a notice, `changed_in_trash` and those of §18.8, and **Leave them here** on `left_drive`: those since `until` or before are told no more. `until` is always the group's `newest_at` that was on screen, whether the group is open or not (2026-12-29): the button is for the whole group, whose number its title and the button's description say. Its files are in the order of their folders and names, so "as far as shown" would have hidden some that weren't and left others |
| method | `ShowInFolder(account, relative_path, activation_token)` | any | the daemon resolves the path inside the folder (no links followed), then the portal's `OpenDirectory` with the file's fd; without the portal, `org.freedesktop.FileManager1.ShowItems`; the result as §5.8 |
| signal | `ConflictsChanged(account)`, `SyncIssuesChanged(account)` | | |

Names from the provider (files, folders, people) arrive as raw strings; the window's Rust side makes
the display string (§14: the escaped set, isolates inside sentences) and QML draws it as plain
text.

### 10.6 The page "Files that can't sync" (2026-12-22)

**While syncing is paused** (2026-12-29) the buttons that need a running sync (**Try again**, and those of deleted
links and documents in the trash, §18.8) say so and send nothing: "Asya Drive can't do this while syncing is
paused. Resume syncing, then try again." When the background service answers `NotSyncing` for another reason, no
reason is made up: "This account isn't syncing now, so Asya Drive can't do this yet." `OnlyDownloads`, when the
mode changed under the page: "This account only downloads, so Asya Drive can't restore documents on Google Drive.
Restore them in its trash." with **Open Google Drive's trash**.

A sub-page of the account, opened from the banner, "2 files wait", the notification or the activity
list. Top: **Back**, caption "{Account}", title **Files that can't sync**, body "Everything else
syncs. Asya Drive doesn't delete any of these files." Then up to three sections with a `heading`:
**To fix**, **Waiting**, **Good to know**; an empty one isn't shown.

Each section is a card of groups. A group is an expander: its title with the count (`body` 600), one
sentence saying what happens to the files and what to do (`caption`), its button at the right.
Opened, it lists the files in `rowHeight` rows: name, "in {folder}", the reason of the file where
the group has several (§10.1's wording, `caption`), and **Show in folder** when the file is on this
computer. More are read as the list scrolls
(2026-12-29, §2; before: 50 and then **Show more**). One group is open at a time, and the only one in
"To fix" is open from the start.

**To fix**

| Group | Title | Sentence | Reasons (§10.1's rows and the core's) |
| --- | --- | --- | --- |
| `rename_here` | {n} names to change on this computer | OneDrive can't take these names, so the files are only on this computer. Rename them, and they sync. | character, forbidden name, outer space, only capitals, not valid text, longer than 255 characters, path longer than 400, name taken on OneDrive |
| `rename_there` | {n} names to change on OneDrive | This computer can't take these names, so the files are only on OneDrive. Rename them there, and they sync. | too long for Linux, path too long, not allowed here, reserved by Asya Drive, two items with one name in a folder (`SameName`: "Another item in this folder has the same name. Rename one of them on OneDrive."), `name` of `ListUnusableItems` |
| `name_taken_here` | {n} files are in the way | Something that doesn't sync, such as a link, has the name of a file on OneDrive. Move it away, and the file comes. | `TakenHere` |
| `like_unsynced` | {n} folders share a name with a folder you don't sync | They are only on this computer. Rename them, or check the folder in Choose folders. | `LikeExcluded` |
| `only_here` | {n} files are only on this computer | They are in folders you chose not to sync. Move them elsewhere to sync them. Button **Leave them here**: the group goes until another file joins it. | `InExcluded` |
| `stays_here` (2026-12-29) | {n} files stayed in folders you don't sync | Changes only come from OneDrive, so these files weren't uploaded and are only on this computer. Move them elsewhere if you need them. | `InExcluded`, while changes only come from the drive |
| `not_compared` (2026-12-29) | {n} files couldn't be compared | They are in folders you chose not to sync. OneDrive has a file of the same name but doesn't say whether it is the same, so they weren't removed. Delete them yourself if you don't need them. | `NoHash` |
| `unreadable` | {n} files or folders can't be read | You don't have permission to read them, or the disk reported an error. Nothing in them counts as deleted. | `Unreadable` |
| `too_large` | {n} files are too large | OneDrive takes files up to 250 GB. They stay on this computer only. | `TooLarge` |
| `no_permission` | {n} changes OneDrive doesn't allow | You can't change these files on OneDrive. Your versions stay on this computer. | `NoPermission` |
| `refused` (heading reworded 2026-12-29) | {n} files OneDrive won't sync | Each file says why, and where its newest version is. In the rows: "Microsoft says it holds malware, so it wasn't downloaded. If there is a copy here, it is an older version." (`malware_there`) \| "Microsoft says it holds malware and didn't take it. It, or your last change to it, is only on this computer." (`malware_here`) \| "OneDrive didn't accept it, so your change to it is only on this computer." A heading has to be true for every file under it, and a file that never came here is not "only on this computer". **Try again** | `Malware`, `Rejected`, `TooManyItems` |
| `not_as_listed` | {n} files don't arrive complete | What OneDrive sends isn't the file it lists, so Asya Drive didn't keep it. The files are on OneDrive; open them there. Asya Drive tries again when they change. | `ContentDiffers` without `try_later` |
| `still_here` | {n} files couldn't be removed or replaced | {They couldn't be moved to the trash. \| Their folder holds files that don't sync.} They were left in place; delete them yourself if you don't need them. | `Trash refused`, `HoldsUnsynced` |

| `changed_in_trash` (2026-12-29) | {n} files were changed as they went to the trash | Your last change to them may be only in the trash. Restore them from there if you need them. Button **Got it** | each file's row says where it is: "In the trash: {path}" (`trashed`; without it "It couldn't be looked at in the trash.") |

**`changed_in_trash`** (2026-12-29). The file was changed at the very moment Asya Drive moved it to the
trash, or nobody could see whether it was. Nothing is lost, but the user's last change may be in a
place nobody looks. So it is in "To fix", although there may be nothing to do.

- Its rows have no **Show in folder**: at the old place is another file, or none. The path can be
  selected and copied.
- **Got it** says only that the user has read it, for the whole group (§10.5). It dismisses up to the newest file there was,
  so one that joins while the page is open stays. It asks nothing and has no Undo: no file changes.
- It has no **Try again** and does not age; it goes when the files have left the trash or with **Got
  it**.

**Waiting** (Asya Drive tries again by itself; no banner, no dot, no notification)

| Group | Title | Sentence |
| --- | --- | --- |
| `in_use` | {n} files are open in another program | They sync once they are saved and closed. |
| `changing` | {n} files keep changing | They sync once they haven't changed for a moment. |
| `locked` | {n} files are locked on OneDrive | Someone has them open or checked out. Your changes stay on this computer until then. |
| `try_later` | {n} files aren't ready on OneDrive | OneDrive is still working on them. Asya Drive tries again {in about an hour \| at {time}}. |
| `quota` | {n} files wait for space on OneDrive | They're safe on this computer. (The banner of §5.3 is louder than the group.) |

A file that has waited 24 hours moves to **To fix** in a group with the same title, and its sentence
begins "For more than a day now." with **Try again**. `quota` doesn't move; its banner is there from
the start.

**Good to know** (nothing to do; never a banner, except Live Photos once)

| Group | Title | Sentence |
| --- | --- | --- |
| `live_photo` | {n} Live Photos have only the still picture here | OneDrive sends only that part. The moving part is on OneDrive only, so don't delete the photos there if you want to keep it. |
| `as_served` | {n} files differ from what OneDrive stores | OneDrive changes some files as it sends them, protected Office files for example. They open as usual. If you edit one here, Asya Drive keeps your version as a second copy and leaves the one on OneDrive alone. |
| `not_supported` | {n} shared folders and notebooks aren't synced | Asya Drive doesn't sync these yet. They stay on OneDrive as they are. |
| `no_place` | {n} items have no place in your OneDrive | OneDrive lists them without saying where they belong, so Asya Drive leaves them alone. **Show details** (`folder`, `folder_missing`, `loop`, `too_deep`, `other_drive`) |
| `links` | {n} links aren't synced | The files they point to aren't affected. |
| `special` | {n} system files aren't synced | Sockets, pipes, and folders such as lost+found. |
| `other_disk` | {n} folders are on another disk | Another disk or a Btrfs subvolume begins there. Asya Drive syncs only the disk your folder is on. |

- A file is in one group: the first that fits, in the order of these tables.
- **States.** Loading: a spinner. Empty: `cloud-check`, **Everything syncs**, "Files that need your
  attention are listed here." Error: "Couldn't read the list." with **Try again**. Not known (2026-12-29:
  `known` is false, as nothing has synced the account since the background service started): **Not known yet**,
  "Asya Drive doesn't know yet which files can't sync. It shows them here once this account syncs again.", and
  over files that are known already "There may be more. Asya Drive shows all of them once this account syncs
  again." A group that isn't there then is not "done", and a number that is absent is never shown as 0.
- **Changes while open.** A group whose last file was fixed leaves; the focus goes to the next group
  (polite: "{title}: done"). Opened groups and the scroll position stay.
- **Keyboard** (2026-12-29, §2). Tab stops at the current row and its buttons; Up and Down move between
  rows; Space or Enter opens and closes a group, or shows a file in its folder. A group's accessible name is its title,
  its description the sentence, with the state `expanded`.

## 11. Notifications and the tray

### 11.1 Notifications

Sent by the daemon (notification portal in the Flatpak, `org.freedesktop.Notifications`
otherwise), only when the user is needed, and not while the window is focused on that account's
matching page (`ReportView`, §4.5). One notification per kind and account, replaced in place when it
updates; a burst becomes one ("{n} files…"). The default action opens the window on the matching
page.

- **Title (summary)**: always plain text; names in it have the §14 escapes and isolates, and the
  whole title is cut to 100 characters with "…".
- **Body**: `&`, `<` and `>` are escaped only when the notification server reports the
  `body-markup` capability (otherwise the text goes as it is, since the server will not parse it);
  names get the same escapes and isolates.
- **Actions**: a button press (`ActionInvoked`, or the portal's `ActionInvoked`) is accepted only
  from the current owner of `org.freedesktop.Notifications` or from the portal, and only for a
  notification the daemon sent.

| When | Title | Body | Button |
| --- | --- | --- | --- |
| Safety stop (this computer) | Syncing stopped to keep your files safe | {n} files would be deleted from OneDrive. Nothing was deleted. | Review |
| Safety stop (OneDrive) | Syncing stopped to keep your files safe | {n} files would be deleted from this computer. Nothing was deleted. | Review |
| OneDrive looks empty | Syncing stopped to keep your files safe | OneDrive suddenly looks empty. Nothing was deleted on this computer. | Review |
| Conflict | {name} changed in two places | Both copies were kept in {folder}. | Review |
| Conflicts (several) | {n} files changed in two places | Both copies of each were kept. | Review |
| Signed out | Sign in to keep syncing | Microsoft ended the sign-in for {account}. Your files are safe. | Sign in |
| Signed out, saved sign-in of another account (2026-12-15) | Sign in to keep syncing | The saved sign-in for {account} belongs to a different account. Your files are safe. | Sign in |
| Signed out for another reason (2026-12-15: sign-in missing, the organisation must approve, blocked by policy, permissions withdrawn, client ID refused) | the account page's title for it (§5.2) | Syncing stopped for {account}. Your files are safe. | Open Asya Drive |
| OneDrive replaced (2026-12-15) | Your OneDrive was replaced | Syncing stopped for {account}. Nothing was deleted. | Review |
| Password store problem (2026-12-15: not running, not answering, can't encrypt, no default keyring) | Asya Drive can't reach your password store | {account} can't sync until it can. | Open Asya Drive |
| Folder missing | Your OneDrive folder is missing | {path} isn't there. Nothing was deleted on OneDrive. | Open Asya Drive |
| Disk full (reworded 2026-12-22) | Not enough disk space | {account} waits until there is more space. Nothing was deleted. | Open Asya Drive |
| Files can't sync (2026-12-22: only "To fix" of §10.6, once the count has stood still for a minute; at most one a day, and only when files were added) | {n} files can't sync | Open Asya Drive to see why and what to do. | Review |
| `link_in_trash` (2026-12-29, as the next two) | {n} links open documents that are in the trash on Google Drive | Google deletes them there for good after 30 days. Restore those you want to keep. | Review |
| `left_drive` | {n} files are no longer in your Google Drive | Your copies stay here and no longer sync. | Review |
| `changed_in_trash` | {n} files were changed as they went to the trash | Your last change to them may be only in the trash. Restore them from there if you need them. | Review |
| No usable trash (2026-12-22, replaces one notification per refused file) | Asya Drive can't use the trash | Changes that replace or remove files wait. Nothing was deleted. | Open Asya Drive |
| OneDrive full (2026-12-22) | Your OneDrive is full | {n} files wait to be uploaded. They're safe on this computer. | Open Asya Drive |
| The folder: replaced, from another time, emptied, unmarked, others can write to it, unreadable, read-only (2026-12-22) | the page's title (§5.6) | Syncing stopped for {account}. Nothing was deleted. | Open Asya Drive |
| OneDrive not found, the record unusable, a newer Asya Drive needed, folders to check (2026-12-22) | the page's title (§5.6) | Syncing stopped for {account}. Your files are safe. | Open Asya Drive |
| Nothing synced for 24 hours though the computer was online, for a reason of Microsoft's or Asya Drive's (2026-12-22; once until it syncs again) | {account} hasn't synced since yesterday | Asya Drive keeps trying. Your files are safe. | Open Asya Drive |

The six groups that only ask for a look (2026-12-29: `link_deleted`, `link_in_trash`, `left_drive`,
`overtaken`, `took_along`, `changed_in_trash`) have a notification each. Once the count has stood still for a
minute; the four that only tell what happened at most once a day.
A number on the screen is corrected at once when there are fewer than it says.

**Review** of a conflict's notification opens the page **Conflicts** (§10.1; 2026-12-29).

Files that download when they are opened have two more (2026-12-30, §20.7): one that couldn't be opened, and on Linux
a long download a program waits for.

No notification for: a new version (§21); a finished sync, downloads and uploads, a successful sign-in, going offline;
and (2026-12-22) a disk that isn't connected, files that wait, everything under "Good to know", and
the watch limit, which slows Asya Drive down but needs nobody (its banner stays, §5.3).

### 11.2 The tray

Where the desktop shows StatusNotifierItems (Plasma, Xfce, Cinnamon, most bars; not stock GNOME):

- **Icon** (2026-12-30; a cloud outline until then, which nobody took for Asya Drive): the app icon in one colour, a full
  folder with the cloud cut out of it. In the cloud an up arrow while syncing, a pause mark when paused, "!" when an
  account needs attention; monochrome, as tray icons are on both Plasma and the GNOME extensions.
- **Left click** opens the window (raises it if open). On a Mac (2026-12-30) it opens the menu, as with every item
  of the menu bar there; **Open Asya Drive** is its first command.
- **Menu**: a header "Asya Drive" (bold) with the overall state below it ("Syncing · 3 files", "Up to
  date", "Paused", "Needs attention"; with files to review only (2026-12-29) the "!" icon and "2 files to
  review", and "can't sync" comes first when both are there), a separator, **Open Asya Drive**, **Pause syncing** /
  **Resume syncing** (all accounts), **Open {account} folder** (one per account), a separator,
  **Quit**. The desktop draws the menu.

## 12. Components

All in `app/qml/Controls/`, built on Qt Quick Templates; every state from `Theme`. Common to all:
disabled = `disabledOpacity`, no hover; focus = `focusRing`; hover and pressed = the overlays over
the control's own fill; minimum target `pointerTarget`; text is plain text.

| # | Control | Look | States and notes |
| --- | --- | --- | --- |
| 12.1 | **Button, primary** | `accent` fill, `textOnAccent` text, `body` 600, `controlHeight`, padding 0 `space4`, `radiusControl` | hover `accentHover`, pressed `accentPressed`; one per view, the default action (Enter) |
| 12.2 | **Button, secondary** | `field` fill, 1 px `lineStrong`, `text` | hover/pressed overlays |
| 12.3 | **Button, quiet** | no fill, `textSoft`, padding 0 `space3` | overlays on hover/pressed; a **danger** variant uses `danger` text |
| 12.4 | **Icon button** | `pointerTarget` square, `iconSmall` `textSoft`, no fill | tooltip and accessible name always |
| 12.5 | **Switch** | `switchTrack`, `radiusSwitch`; `switchThumb` at `switchInset` | on: `accent` track, `textOnAccent` thumb; off: `control` track, `surface` thumb; the label toggles it too; Space toggles; thumb slides (§13); **not known** (2026-12-29): no fill, a 2 px `control` outline, a `control` thumb in the middle, turned on when used; **busy**: `spinnerSmall` at its left, and it takes no press |
| 12.6 | **CheckBox** | `checkBox`, `radiusCheck` | unchecked: `checkBoxBorder` `control` border on `field`; checked: `accent` fill, `textOnAccent` check mark; partly: `accent` fill, `textOnAccent` dash; the label and its row are the target; Space toggles |
| 12.7 | **TextField** | `controlHeight`, `field` fill, 1 px `control` border, `radiusControl`, padding 0 `space3`, placeholder `muted` | focused: 2 px `accent` border (the ring); error: `danger` border and a message line under it linked as the accessible description; read-only: `subtle` fill, no border; keeps its own Ctrl+Z |
| 12.8 | **ComboBox** | as TextField with a chevron at the right | popup: `surface`, `shadow`, `radiusControl`, rows `treeRowHeight`, selected row `selected` with a check mark; Up/Down change the value without opening, Alt+Down or Space opens, Esc closes only the list; as wide as its longest choice; a value that is none of them shows its placeholder in `muted` (2026-12-29) |
| 12.9 | **ProgressBar** | `progressHeight` track `line`, `radiusProgress`, fill `accent` | indeterminate: a 30 % segment sliding (still with reduced motion); the storage bar takes its colour from the level of §5.5: `warning` from 90 %, `danger` when full or over the limit (then drawn full) |
| 12.10 | **Toast** | inverted: fill `text`, text `surface`, the action in the other theme's `link`; `radiusDialog`, `shadow`, padding `space3` × `space4`, width `min(toastMaxWidth, pane − 2×space4)`, bottom centre, `space4` above the edge or above a pinned bottom bar | shows for `undoGrace`, also when the user turns to another window meanwhile; one that comes while the window is not the active one waits for them, for `toastUnseen` (60 s) at the longest (2026-12-30: the owner saw one that never left beside another window); hovered or focused, the window holds the pending change (§4.5); one at a time (a newer toast commits the older one's change); reachable by F6 and last in Tab order; Undo also on Ctrl+Z; announced politely to screen readers; one with Undo goes when the daemon says how the change ended, not after a time of its own (§19.8) |
| 12.11 | **Banner** | inside the page, full width, `radiusCard`, 1 px tint line, tint fill, `icon` in the state colour, `body` `text`, action as quiet button at the right | info (accent), warning, error (danger), success; not dismissible while the condition holds |
| 12.12 | **Card** | `surface`, 1 px `line`, `radiusCard`, padding `space4` | a card that is a recommended choice (safety stop) takes `successTint` / `successLine` |
| 12.13 | **ListItem** | `rowHeight` (two lines) or `rowHeightCompact`; `chip` (`subtle`, `radiusChip`) with an `iconSmall` icon; name `body` 600, second line `caption` `muted`; trailing columns `small` | rows divided by 1 px `divider`; hover overlay; selected `selected`; navigation lists (sidebar) select on focus, others on Enter |
| 12.14 | **Dialog** | sheet over `scrim`, centred on the window, `surface`, `radiusDialog`, `shadow`, width `min(dialogWidth…, window − 2×space6)`, padding `space6`; title `dialogTitle`; buttons right-aligned, Cancel then action, `space2` apart; the body scrolls when tall | focus trapped; Esc = Cancel; Enter = the action unless it is destructive (then Enter does nothing until it is focused); opens on the first field, or on Cancel when the action is destructive; never focuses a destructive button by default, and ignores keys for 500 ms (a `Theme` duration, added with the control) after the window was activated from outside (another start, a notification), so keys typed for another window cannot confirm it (2026-12-15, the security review) |
| 12.15 | **TreeView row** | §8.1 | §8.6, §8.7 |
| 12.16 | **Expander** | quiet button with a chevron that turns 90° | Space/Enter toggle; `expanded` exposed (`Expandable.qml`; Qt 6.8 has no such state, and says nothing) |
| 12.17 | **Spinner** | `spinnerSmall` or `spinnerLarge`, a 2 px `accent` arc | one turn per `spinnerTurn`; reduced motion: a still ring, the text beside it does the talking |
| 12.18 | **TabBar** | text tabs, `body` 600, active tab `text` with a `tabUnderline` `accent` underline, inactive `muted` | Left/Right move, Ctrl+PageUp/PageDown from anywhere on the page |
| 12.19 | **TextPreview** (2026-12-29) | `subtle` fill, `radiusControl`, padding `space3`, `small` text that wraps; at most `detailsLines` lines tall, then it scrolls | one tab stop, on the line read last, which has the `selected` fill; Up/Down, Page Up/Down, Home and End move on; at the first and the last line the dialog scrolls on; each line is a list item, an empty one is read as "Empty line" |
| 12.20 | **Menu** | at least 276 wide, `surface`, 1 px `lineStrong`, `radiusCard`, `shadow`; rows of 32 with an icon, the words and the keys at the right | Up, Down, Tab, Home, End and first letters move, Enter chooses, Esc or a press outside closes; opened from the keyboard the first row has the ring; the focus goes back to where it was |
| 12.21 | **ChoiceRow** (2026-12-30) | §20.10 | one of a few choices, each with a sentence; a disabled one stays reachable and says why |

## 13. Motion

Short and calm, never decorative.

| Token | Value | Use |
| --- | --- | --- |
| `fast` | 100 ms | colour changes: hover, press |
| `base` | 160 ms | switch thumb, expander, check mark |
| `slow` | 220 ms | page change, dialog and toast in and out |
| `spinnerTurn` | 1000 ms | one spinner turn |
| `easeIn` / `easeOut` | in-cubic / out-cubic | leaving / entering |
| `slideDistance` | 8 px | page changes slide this far in the direction of travel, with a cross-fade |
| `dialogScaleFrom` | 0.98 | dialogs fade and scale up from this |

**Reduced motion**: read from the Settings portal (`org.freedesktop.appearance` `reduced-motion`;
where a portal does not have it, GNOME's `enable-animations` and Plasma's `AnimationDurationFactor`
through the same portal). When reduced: no slides, scales or spins; colour changes and cross-fades
only, at `fast`; indeterminate progress and spinners stand still.

## 14. Text, names, numbers

- **Plain text always**: file, folder, account and people names and the provider's messages are
  drawn with `Text.PlainText` (ARCHITECTURE §10).
- **Escaped characters**: exactly U+202A–U+202E (bidirectional embeddings and overrides),
  U+2066–U+2069 (bidirectional isolates), U+2028 and U+2029 (line and paragraph separators), the
  C0 controls (U+0000–U+001F), DEL (U+007F) and the C1 controls (U+0080–U+009F) are shown as
  `\u{XXXX}` (the logs escape more, for example zero-width characters and backslashes; that is
  the log formatter's rule, ARCHITECTURE §12, not the interface's), by the window's Rust side before QML sees them
  (and by the daemon in notifications and logs). The marks LRM (U+200E), RLM (U+200F) and ALM
  (U+061C) are left alone: they cannot reorder text outside the name.
- **"Asya Drive" stays on one line** (2026-12-29): in every title and sentence of the app that can
  wrap, the name is drawn with a no-break space, so no line ends in "Asya" with "Drive's" below it.
  It is done where the text is drawn (`Label.words`), in one place: the sentences in the source,
  what a screen reader gets and what is copied keep an ordinary space, so searching and pasting them
  works.
- **Isolates**: every name placed inside a sentence ("{name} changed in two places") is wrapped in
  FSI (U+2068) … PDI (U+2069), so a right-to-left name cannot reorder the words around it. A name
  that stands alone in its own label needs none. The order is fixed: a name is escaped first and
  wrapped second, and nothing escapes the finished sentence, so our own isolates stay isolates.
- **Eliding**: file names and paths elide in the middle (the extension and the last folder stay);
  other text at the end. The full text is the tooltip and the accessible name.
- **Paths** show the home folder as `~`.
- **Sizes**: 1024-based, labelled bytes, KB, MB, GB, TB; at most one decimal, and a trailing ".0" is
  dropped ("512 bytes", "12 KB", "1.2 MB", "312 GB", "1 TB"); tabular figures. Speeds use the same
  KB (1024 bytes per second). This is what OneDrive shows: a 1 TB plan is 1,099,511,627,776 bytes
  and the free plan 5,368,709,120, which OneDrive calls "1 TB" and "5 GB"; decimal units would
  read "1.1 TB" and "5.4 GB" and contradict the plan, and IEC labels (GiB) would match neither
  OneDrive nor what users read elsewhere. Exactly (2026-12-15):
  - under 1024 bytes: "{n} bytes" ("1 byte"), with thousands separators;
  - otherwise the largest of KB (2¹⁰), MB (2²⁰), GB (2³⁰), TB (2⁴⁰), PB (2⁵⁰) that is at most the
    value; the value in that unit is written with one decimal below 10 and as a whole number from
    10, then a trailing ".0" is dropped;
  - rounding depends on what the figure means: space **used** and space **free** are rounded down,
    totals (a plan's size, a file's size) to the nearest (half away from zero), and an amount
    **over** a limit up; when rounding reaches 1024 in a unit, the next unit is used ("1 TB", not
    "1,024 GB"); rounding down never leaves a unit (1,023.9 GB used reads "1,023 GB");
  - the unit is chosen once per figure, so "{used} of {total}" may mix units ("312 MB of 5 GB").
- **Numbers are written the English way whatever the system locale** (2026-12-15): "." for
  decimals and "," for thousands, like the rest of the English text.
- **Counts**: with thousands separators ("1,204 files"); singular and plural written out ("1 file",
  "2 files").
- **Times**: in lists relative ("now", "2 min", "1 h", "Yesterday", then "12 Dec"); in conflicts and
  details absolute ("15 Dec 2026, 10:24", in the system's 12 or 24 hour clock). "Checked 2 minutes
  ago" in the status header. In "Last updated {when}" (§5.5): "just now", "1 minute ago", "{n}
  minutes ago", "1 hour ago", "{n} hours ago", "yesterday at 10:24", "on 12 Dec at 10:24", "on 12
  Dec 2025 at 10:24".
- **Conflict copies** are named "{name} (conflict, {device}, {YYYY-MM-DD}){.ext}" (ARCHITECTURE §6),
  where {device} is the "Name of this computer in conflict copies" of Settings › General (by default
  the first label of the host name).

### Each system's own words (2026-12-30)

A text names what is on this computer as its system does; `app/src/accounts/system.rs` is the one place that knows how.
What is on the drive keeps the service's words.

| | Linux | Windows | macOS |
| --- | --- | --- | --- |
| Where a deletion ends | the trash | the Recycle Bin | the Trash |
| Its button | Move to trash | Move to Recycle Bin | Move to Trash |
| Where sign-ins are | your keyring, your system's password store | Credential Manager | your keychain |
| A good disk for the folder | a Linux disk (ext4, Btrfs or XFS) | a built-in disk with NTFS | a disk with APFS |
| Start at login was forbidden | your desktop's settings for background apps | Apps, then Startup | General, then Login Items |
| It isn't installed (§9.2) | a development build | a development build | not in the Applications folder |

States only Linux can have (no password store is running, it doesn't encrypt, no keyring is open, no default one) keep
Linux' words everywhere.

## 15. What M1 shows

Decided by ux-designer, 2026-12-15. M1 (ROADMAP) adds and removes OneDrive accounts, keeps each
sign-in in the Secret Service and shows each account's storage. Nothing syncs yet: the folder step,
selective sync and every sync state come with M2–M5. This section says exactly what the window
holds in M1 and points to the sections that define each part. Everything here belongs to the full
design and stays, except the items marked **M1 only**; §15.10 says which milestone replaces each.

### 15.1 What is in the window

| Part | In M1 | Defined in |
| --- | --- | --- |
| Connection pages, including "Not our service" and (2026-12-15) "Accounts couldn't be loaded" | yes | §4.5 |
| Welcome | yes, with one M1-only line | §7.2, §15.3 |
| Sign in page: Ready, Waiting, keyring states and every error | yes, without a step label | §7.3, §15.3 |
| Folder and Choose folders steps | no (M3, M5) | |
| Sidebar | yes | §4.2, §15.4 |
| Account page: identity line, status header, Storage card | yes | §5.1, §5.2, §5.5, §15.5 |
| Folder and Transfers cards, banners, Recent activity, Activity, Conflicts, safety stop, Choose folders | no | |
| Sign in dialog | yes | §5.2 |
| Settings: Accounts and About tabs | yes | §9, §15.6 |
| Settings: General and Sync tabs, Quit Asya Drive | no (M4–M6, with what they set) | |
| Dialogs Sign out and Use your own client ID | yes | §9.4 |
| Keyboard shortcuts dialog (Ctrl+?) | yes, with M1's shortcuts | §15.7 |
| Toasts | yes; none has Undo, as nothing in M1 is a pending change | §12.10 |
| Notifications and the tray | no (M6); a signed-out account shows in the sidebar and on its page | §11 |

**Icons M1 uses** (Lucide): the bundled `cloud-check`, `cloud-exclamation-point`, `cloud-off` and
`unplug`, plus `cloud`, `log-in`, `key-round`, `shield-alert`, `triangle-alert`, `circle-alert`,
`plus`, `settings`, `copy`, `chevron-right` and (2026-12-15, for "Microsoft asked to wait")
`clock`. The Not our service page uses the bundled `shield-exclamation-point`.

**Sign-in error pages** (§7.3 says "the state's icon (warning or danger tint)"; exactly):

| Error | Circle | Icon |
| --- | --- | --- |
| No password store (every reason), no default keyring, keyring still locked, no keyring open | `warningTint` | `key-round` |
| Organisation must approve, blocked by policy, permissions missing | `warningTint` | `shield-alert` |
| Different account | `warningTint` | `triangle-alert` |
| No OneDrive | `warningTint` | `cloud-exclamation-point` |
| Cancelled in the browser, took too long | `subtle` | `log-in` |
| Offline | `subtle` | `cloud-off` |
| Microsoft asked to wait | `subtle` | `clock` |
| Already added | `subtle` | `cloud-check` |
| Unreadable answer, couldn't start, any other | `dangerTint` | `circle-alert` |
| Too many accounts (2026-12-15) | `warningTint` | `triangle-alert` |
| Too many sign-ins at once, and the Sign in dialog's "{account} is busy" (2026-12-15) | `subtle` | `log-in` |

The sign-out dialog's states (§9.4) are text in a dialog and carry no icon. The account page's
signed-out rows take the icons of §5.2 (2026-12-15).

**Light and dark**: M1 adds no colour. The storage bar's fills (`accent`, `warning`, `danger`) are
5.1:1 or more against `surface` in both themes, above WCAG's 3:1 for graphics; the state words are
in `text` and `muted` (§2).

### 15.2 Starting the window

1. Connecting (§4.5); the owner check (§4.5) runs before the first call.
2. The window reads `Accounts` (`ListAccounts`). None: the welcome page, without the sidebar.
   Otherwise: the sidebar and the page of the account stored in `window.toml` (§4.1), or of the
   first account. When the call fails (2026-12-15): `Failed` shows the page "Accounts couldn't
   be loaded" (§4.5), any other failure its connection page; never the welcome page.
3. Whenever a connection page interrupts (§4.5) and the daemon answers again, the window returns to
   the page and account it showed, if the account still exists.

Accounts added or removed from elsewhere (the CLI) appear and leave in the sidebar as `Accounts`
changes. If the account on screen leaves, the next one shows (the previous one when it was the
last; the welcome page when none is left), with no toast: this window did not do it.

### 15.3 Adding an account

**Welcome** (first run): §7.2, plus one line under the body, `space3` below it (`small`, `muted`),
**M1 only**: "This early version signs in and shows your storage. It doesn't sync files yet."

**Starting**: **Add account** on the welcome page; on later runs **Add account** in the sidebar or
Ctrl+N (anywhere a dialog isn't open). The Sign in page fills the main pane; when accounts exist
the sidebar stays, with the Add account row drawn selected.

**Sign in**: §7.3 exactly, with no step label (the flow has one step, §7.1); accessible name "Sign
in to OneDrive". The bottom bar holds **Cancel setup** at the left and nothing at the right. Esc is
Cancel setup on Ready and on the error pages, and on Waiting or a keyring state stops this attempt
and returns to Ready (§7.1's table).

**Cancel setup** stops any attempt and leaves the flow: to the welcome page on the first run,
otherwise to the page shown before (the account page or Settings). No toast: nothing was added.
Choosing an account in the sidebar, Ctrl+1…9 or Ctrl+, while the flow shows leaves it the same way.

**Success**: M1 has no folder step, so the flow ends here. The daemon has created the account (in
its state "Setup not finished", §2); the window selects it in the sidebar, shows its page and the
toast "Signed in as {email}", and asks for attention if it is not the active window (§7.3).
With no folder step there is nothing to confirm before anything uploads (nothing can), so the
address is shown at once instead: in that toast and on the account page's identity line (§7.4,
2026-12-15). The folder step that comes with M3 is where an account is confirmed.

**Keyring pages**: **Unlock your keyring**, **Set up your keyring** and their dismissed pages, with
the line under **Cancel** (§7.3, 2026-12-15).

**Errors**: §7.3's table, every row including those added on 2026-12-15 (the password store rows,
no default keyring, Microsoft asked to wait, permissions missing, unreadable answer, couldn't start,
and the two "too many" rows, accounts and sign-ins at once),
with the icons of §15.1, each with **Show details** and the code and details of §7.3.
**M1 only**: both "Already added" rows read title **This account is already added**, body
"{email} is already added.", action **Show account**, which leaves the flow and shows that account. The new sign-in's tokens were discarded by
the daemon; the existing account is untouched.

**Closing the window** while the flow shows cancels a running attempt (the sign-in id belongs to
the window's connection); nothing is stored. An account whose sign-in already succeeded is
complete as far as M1 goes.

### 15.4 The sidebar

As §4.2: "ACCOUNTS", one row per account in the order added, **Add account**, a spacer,
**Settings**. It shows with one account too (it holds Add account and Settings) and is hidden on the
welcome page and the connection pages. Long names are elided at the end, with the full name as
tooltip.

| Account state | Dot | Second line |
| --- | --- | --- |
| Setup not finished | `muted` | **M1 only**: "Not syncing yet" |
| Signed out, every reason (2026-12-15: ended, another account's sign-in, sign-in missing, the organisation must approve, blocked by policy, permissions withdrawn, client ID refused, a reason the window doesn't know) | `warning` | "Needs attention" |
| Keyring locked (also a store that shows no keyring at all, and a renewed sign-in waiting to be saved, §5.2) | `muted` | "Waiting for keyring"; on macOS "Waiting for keychain", on Windows "Waiting for sign-in" |
| Password store missing, not answering, can't encrypt (2026-12-15) | `warning` | "Needs attention" |
| No default keyring (2026-12-15) | `warning` | "Needs attention" |

M1 never shows "OneDrive replaced": its accounts have no folder, so they take a replaced drive
without asking (§5.2).

Accessible name of a row: "{name}, {service}, {second line}", for example "Personal, OneDrive, Up to
date"; the service is left out when the name is just that, or when the window doesn't know it (§18.9). The selected row follows the page.

### 15.5 The account page

Identity line, status header, Storage card across both columns (§5.1, an account without a
folder). The header shows one of:

| Account state | Circle, icon | Title | Detail | Buttons |
| --- | --- | --- | --- | --- |
| Setup not finished | `subtle`, `cloud` in `muted` | **M1 only**: Not syncing yet | This version of Asya Drive signs in and shows your storage; syncing comes later. Nothing on OneDrive is changed. | none |
| Signed out | `warningTint`, `log-in` | You're signed out | Microsoft ended the sign-in for {email}. Sign in to continue. | **Sign in** (the dialog of §5.2) |
| Keyring locked (also a renewed sign-in waiting to be saved, §5.2; reworded 2026-12-15) | `subtle`, `key-round` | Waiting for your keyring | Asya Drive keeps your sign-in in your keyring, and it's locked. Unlock it so Asya Drive can read and save your sign-in. | **Unlock** |
| Password store missing | `warningTint`, `key-round` | Asya Drive can't reach your password store | Asya Drive keeps your sign-in in your system's password store, and none is running. Start it, or log out and back in. | **Try again** |
| Signed out, saved sign-in of another account (2026-12-15) | `warningTint`, `log-in` | You're signed out | The saved sign-in for {email} belongs to a different account, so Asya Drive stopped using it. Sign in to continue. | **Sign in** |
| Password store not answering (2026-12-15) | `warningTint`, `key-round` | Asya Drive can't reach your password store | Asya Drive keeps your sign-in in your system's password store, and it isn't answering. Try again, or log out and back in. | **Try again** |
| Password store can't encrypt (2026-12-15) | `warningTint`, `key-round` | Asya Drive can't use your password store | The password store running here only takes sign-ins sent unencrypted, which other programs could read on the way, so Asya Drive won't use it. Switch to one that encrypts them, such as GNOME Keyring, KWallet or KeePassXC. | **Try again** |
| No default keyring (2026-12-15) | `warningTint`, `key-round` | Asya Drive can't find your keyring | Your sign-in for {email} is kept in your password store's default keyring, and none is set. In the app that manages your passwords, make the keyring that holds it the default, then try again. | **Try again** |
| Signed out, sign-in missing (2026-12-15; `missing`) | `warningTint`, `key-round` | Asya Drive can't find your sign-in | Your password store's default keyring has no sign-in for {email} that Asya Drive can use. If you changed your default keyring, make the old one the default again and try again; otherwise sign in again. | Try again, **Sign in** |
| Signed out, the organisation must approve (2026-12-15; `admin_consent_required`) | `warningTint`, `shield-alert` | Your organisation has to approve Asya Drive | {Organisation} now lets only approved apps reach work files, so Asya Drive can't reach the files of {email}. Ask your IT administrator to approve Asya Drive, then sign in again. | Copy a request for your administrator, **Sign in** |
| Signed out, blocked by policy (2026-12-15; `blocked_by_policy`) | `warningTint`, `shield-alert` | Your organisation blocked the sign-in | A rule of {organisation} no longer lets {email} sign in from this app or this device. Your IT administrator can tell you why, and the details help them; then sign in again. | Copy details, **Sign in** |
| Signed out, permissions withdrawn (2026-12-15; `permissions_not_granted`) | `warningTint`, `shield-alert` | Asya Drive lost permissions it needs | The sign-in for {email} no longer gives Asya Drive every permission it needs. Sign in again and accept every permission Asya Drive asks for. If your organisation decides which permissions apps get, your IT administrator can grant them. | **Sign in** |
| Signed out, own client ID refused (2026-12-15; `client_refused`, `builtin_client_id` false) | `warningTint`, `shield-alert` | Microsoft refused your client ID | {email} signs in with a client ID of your own, and Microsoft no longer accepts it: it may have been deleted or changed in the Microsoft Entra admin center. Sign in with Asya Drive's built-in ID, or change the client ID. | Change client ID…, **Sign in with the built-in ID** |
| Signed out, built-in client ID refused (2026-12-15; `client_refused`, `builtin_client_id` true) | `warningTint`, `shield-alert` | Microsoft refused Asya Drive's sign-in | Microsoft no longer accepts the sign-in Asya Drive uses for {email}. Sign in again; if that fails too, use a client ID of your own and report the problem. | Use your own client ID…, **Sign in**; Report a problem beside Show details |
| Signed out, a reason the window doesn't know (2026-12-15) | `warningTint`, `log-in` | You're signed out | Asya Drive can't use the sign-in for {email} any more. Sign in to continue. | **Sign in** |
| The background service couldn't say (2026-12-29) | `subtle`, `cloud` in `muted` | Asya Drive can't show this account's state | The background service couldn't say how this account is. Try again; the details below say what it was. | **Try again** |
| The background service is another version and its answer can't be read (2026-12-29) | `subtle`, `cloud` in `muted` | Asya Drive can't show this account's state | The background service is another version than this window. Close this window and open it again; if that doesn't help, log out and back in. | none |

The last two rows (2026-12-29) stand in place of the state shown before, never beside it: an old
state would be shown as if it held now, and a page without a header says nothing. The second has no
**Try again**, as the same answer would come again. Both have **Show details**; the first's says what
the service answered. **Try again** there asks for the status again as well.
The account's row in the sidebar reads just "OneDrive" meanwhile, as for a state it doesn't know.

The order when several hold, and which store answer gives which row, are §5.2's. **Try again**
calls `CheckNow`. What each signed-out row's buttons do, where "{Organisation}" comes from, and
the **Show details** expander under the detail line (on every row above but Not syncing yet and
Keyring locked, whenever `AccountProblem` gives details) are §5.2's too (2026-12-15). "Change
client ID…" and "Use your own client ID…" open the dialog **Use your own client ID** (§9.4) over
the account page; when it succeeds the dialog closes and the page shows the new state, as after
the Sign in dialog.

The Storage card shows every level and case of §5.5. F5 calls `CheckNow`. Ctrl+O does nothing
(there is no folder) and is not listed. The page's accessible name is "{account}: {title}", for
example "Personal: Not syncing yet".

### 15.6 Settings

Tabs **Accounts · About**, and since M6 the four of §9.1. It is reached from the sidebar's
Settings row, Ctrl+, and Ctrl+Shift+,; not from the welcome page or the first run's flow, where
there is nothing to set and no page for Esc to return to (so §9.4's "No accounts yet" does not show
in M1). Esc returns to the page shown before.

- **Accounts**: one card per account (§9.4) with Name, Storage (§5.5), Advanced → Client ID with
  **Change…** (the dialog **Use your own client ID**, including **Use the built-in ID**), and
  **Sign out** (the dialog with the body for an account without a folder, its keyring and
  password-store states, and what follows, §9.4; every step and result of its 2026-12-15 table,
  including "Couldn't sign out of {account}" and "{account} is busy"). Renaming applies on Enter or when focus leaves;
  the sidebar follows; no toast.
- **About**: §9.5 without Third-party licences (before R1); Diagnostics came with M6: "Asya Drive
  {version}", the install kind, the background service's line when its version differs, the
  free-software sentence, and the links **Source code** and **Report a problem**.

### 15.7 Keyboard, focus and announcements

**Keys that work in M1**: Tab and Shift+Tab, F6, Up and Down in the sidebar, Ctrl+1…9, Ctrl+, and
Ctrl+Shift+,, Ctrl+N, F5, Esc and Alt+Left, Ctrl+?, Ctrl+W and Ctrl+Q, Ctrl+PageUp and
Ctrl+PageDown in Settings, and Ctrl+Z inside text fields. Not in M1: Ctrl+O, and Ctrl+Z outside a
text field (nothing to undo). Up, Down, Home and End in the sidebar change the account and stay in the
sidebar; Ctrl+1…9 leads into the page, to its first control (2026-12-29).

**The ring of a page's heading** (2026-12-29). Lists, conflicts and the safety stop start on their heading, so
that a screen reader reads it first. It shows its focus ring to who came with the keyboard, and to nobody who
came with the mouse, for whom it would look like something to press; the web's `:focus-visible` does the same.
After the setup, and wherever an account is still being read, the focus waits on the account's row and goes on
to the page's button once there is one, unless the user went elsewhere meanwhile.

**Keyboard shortcuts** (dialog, `dialogWidth`, opened by Ctrl+? anywhere): title **Keyboard
shortcuts**; groups with a `heading` each; one `rowHeightCompact` row per shortcut, the action in
`body` at the left and the keys in `small`, `textSoft`, tabular, at the right; one primary
**Close** (Esc closes too). It lists only what works in the running build. In M1:

| Group | Action | Keys |
| --- | --- | --- |
| General | Settings | Ctrl+, |
| | Keyboard shortcuts | Ctrl+? |
| | Move between the sidebar and the page | F6 |
| | Back | Esc |
| | Close the window | Ctrl+W |
| | Minimise the window; full screen, and back (a Mac alone, 2026-12-31, §4.6) | ⌘M; ⌃⌘F |
| Accounts | Add account | Ctrl+N |
| | Show account 1 to 9 | Ctrl+1 … Ctrl+9 |
| | Check again | F5 |
| Settings | Next tab, previous tab | Ctrl+Page Down, Ctrl+Page Up |

**Tab order** (the sidebar, when shown, always comes first: its list as one stop, then Add account,
then Settings; a toast, when shown, always last):

| Page | Order after the sidebar |
| --- | --- |
| Welcome | Add account |
| Sign in, Ready | Sign in with browser → Advanced → (open) Your own client ID → How to create one → Cancel setup |
| Sign in, Waiting | Copy sign-in address → Cancel → Cancel setup |
| Sign in, keyring states | the page's buttons in visual order (Cancel, then Try again when shown) → Cancel setup (the line under Cancel is text, not a stop; it is Cancel's accessible description) |
| Sign in, errors | the actions in reading order (Copy details, Report a problem when shown, then the primary) → Show details → (open) Copy details → Cancel setup |
| Account page | the header's buttons → Show details (when shown, 2026-12-15) → Report a problem (when shown) → (open) Copy details → the Storage card's Try again (when shown) |
| Accounts couldn't be loaded (2026-12-15) | Try again → Copy details |
| Sign-out dialog, error states (2026-12-15) | Cancel → Remove anyway (when shown) → Try again → Show details → Report a problem (when shown) → (open) Copy details; the busy state: Close → Show details → (open) Copy details |
| Settings › Accounts | the tab row → per card: Name → the Storage row's Try again (when shown) → Advanced → (open) Change… → Sign out |
| Settings › About | the tab row → Source code → Report a problem |

**Where focus lands**:
- At start: the selected account's row in the sidebar, or **Add account** on the welcome page.
- On an account page: its first control in tab order (the header's primary button, else the
  Storage card's Try again). A page with no control (Not syncing yet, with no Try again showing)
  leaves focus on the account's row in the sidebar; the page's name is still announced.
- **F6 always arrives** (2026-12-29): on an account page without a control, and while the account is
  still being read, it puts the focus on the header (the identity line and the status), with the focus
  ring; a screen reader reads the account, its state and the detail. The header is no stop for Tab:
  it does nothing, and Tab goes through what can be used. A key that silently does nothing makes
  people think the window hangs.
- After adding an account: as on its page, so usually its row in the sidebar.
- After Cancel setup: where it was before the flow started (the Add account row, or **Add
  account** on the welcome page).
- After the Sign in dialog succeeds: the account page's first control, else its sidebar row.
- Dialogs as §12.14; after signing out as §9.4.

**Announcements** (polite): a page's accessible name when it opens (§4.3); the Sign in page's new
title when its state changes, and an error page's title and body; "{title}. {detail}" when the
shown account's status changes; the storage level as §5.5; toasts. The connection pages announce
their title.

### 15.8 What the daemon provides for M1

Collected from the sections above, so `rust-core` and `provider-api` can build the interface in one
pass. The rules of §4.5 apply (callers, broadcasts, bounds).

| Kind | Name | Caller | Carries | Defined in |
| --- | --- | --- | --- | --- |
| method | `Hello(random)`, `Prove(random, answered, proof)`, in the Flatpak and the AppImage only and on an interface of their own, `Handshake1` | any | the handshake that marks a Flatpak connection as ours | ARCHITECTURE §4 |
| property | `Version` | any | the daemon's version (M0) | §9.5 |
| property | `Providers` | any | one entry, OneDrive | §7.8 |
| property | `Accounts` | any | `[{id, name, provider, kind, email, state, setup_finished}]`, order added; M1's states: `setup_not_finished`, `signed_out`, `keyring_locked`, `secret_store_missing`, `no_default_keyring` (2026-12-15); invalidation only | §7.8 |
| property | `AccountStatus(account)` | any | `{state, detail_values: {email}}`, plus `reason: ended\|account_mismatch\|missing\|admin_consent_required\|blocked_by_policy\|permissions_not_granted\|client_refused` for `signed_out` and `reason: not_running\|not_answering\|no_encryption` for `secret_store_missing` (2026-12-15); no transfers in M1; an unknown reason reads as §5.2's "a reason this window doesn't know" | §5.2, §5.4 |
| method | `AccountProblem(account)` (2026-12-15) | own | `{details?, organisation?, admin_consent_address?}` for the status header's Show details and the signed-out rows' buttons; details kept with the reason across restarts (not for `missing`) | §5.2, §5.4 |
| property | `AccountStorage(account)` | any | figures, level, freshness | §5.4, §5.5 |
| property | `AccountDetails(account)` | any | `{client_id: builtin\|own(id)}`; no folder fields in M1; also picks the `client_refused` row (§5.2) | §9.7 |
| signal | `AccountChanged(account)` | | ids only | §5.4 |
| method | `CheckNow(account)` | any | checks the sign-in and the storage | §5.4 |
| method | `CheckSecretStore()` | any | `Available \| Locked \| NoKeyring \| NoDefaultKeyring \| Missing{reason}` | §7.8 |
| method | `UnlockKeyring()` | any | one prompt at a time; creates the default keyring when there is none; never dismisses a prompt | §5.4 |
| method | `BeginSignIn(provider, client_id?)` | own | a sign-in id bound to the connection; the errors `TooManySignIns` at four sign-ins and `TooManyAccounts` at 1,000 accounts (2026-12-22, §7.3) | §7.8 |
| method | `CancelSignIn(id)` | own | | §7.8 |
| method | `SignInAddress(id)` | own | for **Copy sign-in address** | §7.8 |
| signal | `SignInProgress(id, step)` | unicast to own | `CheckingStore`, `WaitingForKeyring`, `CreatingKeyring`, `BrowserOpened{host}`, `BrowserFailed`, `Succeeded{account_id}`, `Failed{SignInError}`: every error as `{code, details, …}`, with the variants of §7.8 (2026-12-15: `NoSecretStore{reason}`, `NoKeyringOpen`, `NoDefaultKeyring`, `Throttled{retry_at?}`, `PermissionsNotGranted{missing}`, `InvalidResponse`, `LocalFailure`, besides `NoDrive` and the rest) | §7.3, §7.8 |
| method | `ReauthenticateAccount(account)` | own | a sign-in id; `Failed{DifferentAccount{other_email}}`; a replaced drive is taken without asking, since M1's accounts have no folder; the error `Busy` while the account signs in or out elsewhere (2026-12-15), `TooManySignIns` at four sign-ins | §5.2, §5.4 |
| method | `SetClientId(account, id?)` | own | a sign-in id; the ID is replaced only when it succeeds as the same account; no `id` is the built-in one (**Sign in with the built-in ID**); `Busy` as above | §5.2, §9.7 |
| property | `RedirectUri` | any | for the client ID dialogs | §9.7 |
| method | `RenameAccount(account, name)` | own | `Invalid{reason}` | §9.7 |
| method | `SignOut(account, when_store_unreachable: refuse\|defer)` | own | `Ok`, `KeyringStillLocked`, `NoSecretStore{reason: not_running\|not_answering}`, `NoDefaultKeyring`, and (2026-12-15) `Cancelled`, `Failed{details}`; the error `Busy` | §9.4, §9.7 |
| method | `ReportView(account?, page, focused)` | own | M1's pages: `welcome`, `add_account`, `account`, `settings`; drives the storage refresh of §5.5 | §4.5 |
| signal | `Quitting` | | the window closes (§4.5) | §4.5 |

How the daemon carries this (2026-12-15, ARCHITECTURE §4, "The interface in M1"): the four
"properties" with an account are methods (`ListAccounts`, `AccountStatus`, `AccountStorage`,
`AccountDetails`) announced by `AccountsChanged` and `AccountChanged(account)`, since a property
takes no argument and no caller check; `SignOut` returns an id and ends in a unicast
`SignOutProgress` (a keyring prompt can outlast a method call), with `CancelSignOut` for the
dialog's Cancel; `AccountStatus` carries `email` in place of `detail_values`. `Quitting` comes
with `Quit` (M6), `Hello` and `Prove` with the Flatpak. The signatures are in
`crates/ipc/src/lib.rs`. `ListAccounts` answers `Failed` when the core could not start, never an
empty list (§4.5, "When the accounts can't be loaded"). `AccountProblem` (2026-12-15) and the
errors `TooManyAccounts` and `TooManySignIns` are in the daemon since 2026-12-22; when an older
daemon answers `AccountProblem` with an unknown method, the status header shows no Show details
and the admin request has no address (§7.3's sentence without one).

The daemon also keeps, for M1: the Secret Service item per account labelled "Asya Drive: {service}
sign-in for {email}" (§9.4); the list of sign-ins to delete when the store answers again (§9.4);
the account's canonical identity from its first sign-in (§2), whose drive it replaces when the
same person's OneDrive was recreated (§5.2: M1's accounts have no folder, so this is taken without
asking and logged); its name ("OneDrive", the organisation's name, "Work", with " 2" when
taken, §2); and (2026-12-15) why it is signed out with that error's details text, except
`missing`, which is found again at each check (§5.2).

### 15.9 What the window serves

| Kind | Name | Carries |
| --- | --- | --- |
| bus name | `io.github.dogusp.AsyaDrive` | owned without queueing; the single-instance lock (§4.1) |
| method | `org.freedesktop.Application.Activate(platform_data)` at `/io/github/dogusp/AsyaDrive` | raises the window with `activation-token` or `desktop-startup-id` (§4.1) |
| method | `org.freedesktop.Application.Open`, `ActivateAction` | answer with an error |

### 15.10 When the M1-only items go

| Item | Replaced in | By |
| --- | --- | --- |
| The welcome page's "This early version…" line | removed on 2026-12-29, when a setup began to sync both ways | nothing: §7.2's body is true |
| "Not syncing yet" (header and sidebar line) | M3, with the folder step (written 2026-12-29) | §5.2's "Setup not finished" (**Continue setup**) and the sidebar's "Setup not finished" |
| "Already added" with **Show account** | M3 | §7.3's rows with their paths and **Continue setup** |
| The flow ending at sign-in | M3 (Folder), M5 (Choose folders) | §7.4, §7.5, with the step label |

§17 has the whole list for M3, M4 and M5 (2026-12-22).

### 15.11 Decided while building (2026-12-22)

Where this is more exact than the sections above, it is what was built.

**Sidebar.** The second line has no "OneDrive · " in M1: in the 236 px sidebar "OneDrive · waiting
for keyring" was cut at "waiting f…", which lost the part that matters, and OneDrive is the only
provider then. The accessible name says the service (§18.9). Home and End go to the first and last account.

**The sign-in.**

- **Open it again**, a quiet button beside **Copy sign-in address**, opens the same address again:
  a closed tab is the usual reason to be stuck. The window asks the daemon for the address
  (`SignInAddress`), checks it and opens it through the portal.
- While the password store is checked, the page keeps its words with its button busy; the dialog
  of an existing account says "Getting ready to sign in".
- On the two pages an organisation causes, **Advanced** is open already, and **Try again** uses the
  client ID typed there. A dialog has no Advanced, so its sentence names Settings › Accounts.
- In the client ID dialog an error has **Back**, which returns to the field with what was typed.
- A daemon that fails to begin a sign-in shows "Sign-in couldn't start"; a code the window doesn't
  know, "Sign-in didn't work". "Already added" without a known account has no button.
- **No account is added in silence.** A sign-in the user cancelled or left, or that the window lost
  sight of when a call went unanswered, is cancelled at the daemon and followed to its end. If it
  succeeds all the same (the browser was quicker), the window shows that account and says "Signed in
  as {email}"; only a sign-in or a question on screen keeps its page. The toast comes once a page can
  show it, also after the daemon was lost meanwhile.
- A wait that ends later than tomorrow has its date: "Try again after 24 Dec at 10:24."
- The administrator's request names the client ID the sign-in used, and always the one in its link.

**The account page.** Below 760 px of window width the header's buttons stand under its text. A
state the window doesn't know or can't read shows "Asya Drive can't show this account's state" (§15.5). A call without an
answer for 10 seconds (30 for one that changes something) shows "Asya Drive isn't answering".

**Settings.** Esc in a changed Name field restores the name; without a change it goes back. A
program outside the folders packages use reads "A development build".

**A name being typed** is saved when its field leaves the screen, also when the window closes, which
waits up to 2 seconds for the daemon to take it, and also when Asya Drive quits: the daemon goes after the
window (2026-12-31). A text that can't be a name is dropped. Names of one
account are sent one at a time, and only the last of those typed meanwhile. A name the daemon was not
there for is sent when it is back, and one it did not answer is sent once more then (2026-12-29); a
second silence ends that, so that a daemon which stops at a name does not stop for ever. No name is
lost without a word: when it is given up, or refused after its field left the screen, a toast says
"Asya Drive couldn't save the name {name}. Try again in Settings." Only a window that closes while the
daemon is silent can't say it. A name changed by another program shows in the field at once, also while
it has the focus, unless the user has typed there; the focus passing through the field changes nothing.
Esc gives back the name entered last, even while the daemon is still taking it.

**Dialogs and focus.**

- A page whose state changes under a dialog says so and takes the focus only once the dialog has
  closed. Holding Esc closes a dialog, not the page behind it too.
- A toast's 8 seconds start once the window is active and no dialog is open. Toasts show one after
  the other, in order, each until it has had its time, also when the page was replaced meanwhile;
  while another one waits, a toast shows for 3 seconds. A toast that came while the window was not
  active is announced again once it is.
- A dialog's buttons come before its text in the tab order. Text longer than the dialog scrolls
  with Up, Down, Page Up and Page Down. Page Up and Page Down scroll a page, too.
- What removes something is never the filled button: **Sign out** and **Remove anyway** have
  `danger` text.
- A busy button keeps the focus and ignores presses instead of being disabled, so the focus does
  not jump. When a control disappears with the focus, the page's first control gets it.
- Reaching a text field with Tab selects its text. Details longer than 12 lines scroll and are
  then a stop for the keyboard. Toasts without an action take no focus.
- **What an expander opens comes into view** (2026-12-29): **Advanced** in Settings and on the Sign in
  page, and **Show details** everywhere. The page scrolls just far enough to show it, and never so
  far that the expander itself leaves the view. Only when the user opens it: a section that opens by
  itself with an error does not push the error's words away.
- **A toast in a small window** (2026-12-29) floats over the page, and at 640×480 that is part of the
  Storage card. The page does not shrink or jump for a message of some seconds. Instead nothing has
  to stay under it: while it shows, the page scrolls further by the toast's height, a control with the
  focus moves out from under it, and on the Sign in page it stands above the bar with **Cancel setup**.

**Copying and opening.** The sign-in address is marked as a secret for clipboard managers. An
account's address has direction isolates (§14) only when it holds a non-ASCII character, so an
ordinary one is copied clean. Copied details are the text shown. The project's own links are fixed
in the program; they open through the portal, or `xdg-open` where there is none.

**Times** use the 12 or 24 hour clock of the system's locale.

**How it is built.** The account screens are one pure state machine
(`app/src/accounts/machine.rs`): inputs in, effects out, every word in `words.rs`; QML draws its
view. An answer that is late, for another account or from an earlier daemon is dropped.
`QtQuick.Effects` draws the shadows; Debian packages it separately
(`qml6-module-qtquick-effects`).

## 16. Open points

- **A session bus that accepts but never answers**: Qt's own Wayland platform plugin waits on the
  session bus inside `QGuiApplication`'s constructor, with no timeout, before any of our code runs,
  so the window cannot show the Connecting page in that case (found with M0). The daemon and the
  window's own link time out; the Qt side needs an upstream report or a way to start without that
  wait.
- **"Failed to register with host portal … Connection already associated with an application
  ID"** (a warning of Qt's, category `qt.qpa.services`, found with M0 on KWin): harmless, and
  Qt's own. Qt 6.12's `QDesktopUnixServices` (`src/gui/platform/unix/qdesktopunixservices.cpp`)
  sends `org.freedesktop.host.portal.Registry.Register` when it is created, and again from a
  `QDBusServiceWatcher` each time `org.freedesktop.portal.Desktop` appears on the bus; its
  `registered` flag is set only when a reply arrives. When the window is the first program of
  the session to call the portal, its own calls start the portal through D-Bus activation: the
  first `Register` waits in the bus until the portal owns its name, the watcher sees the name
  appear and sends a second `Register` before the first one's reply, and xdg-desktop-portal
  (`src/registry.c`, 1.22) answers the second with that error because the first already
  registered the connection. The registration succeeds; only the warning is wrong. It shows once
  per session at most, on the first start: reproduced every time on a private bus (three runs out
  of three, two `Register` calls with serials 3 and 19, the first answered with success);
  plasma-integration is not involved (it happens with the `gtk3` theme too); on GNOME the shell
  starts the portal first, so it never shows there. No workaround: the only one in our hands is
  starting the portal before Qt, a blocking call at every start for a warning. Upstream: Qt
  should not register again while a registration is pending.
- **Work accounts' recycle bin retention** (§6): the daemon may not be able to read the
  organisation's figure; the wording without a number is the fallback.
- **The 10 MB metered threshold** (§9.3) is a design default; `sync-engine` confirms it is a
  sensible cut for "large".
- **The new thresholds** (2026-12-22: 24 hours until a waiting file or account is news, 10 minutes
  for a failing provider, 1 and 3 seconds before the page changes, 100 MB in the trash) are design
  defaults, to be checked in the runs against the test accounts.
- **Opening the trash** (§9.4, 2026-12-22): there is no portal for it; whether file managers take
  `trash:///` through `org.freedesktop.FileManager1` has to be tried on GNOME and Plasma. Until it
  has, the row has no button.

## 17. What M3, M4 and M5 each show (2026-12-22)

As §15 for M1: what is built when. A part not named waits for the milestone that has its function; a
button without a function is not shown. No release comes out between these milestones, so their
interim wording is for the owner's own trials.

### 17.1 M3, one-way sync

| Part | In M3 | Defined in |
| --- | --- | --- |
| Add an account | Sign-in, then **Folder** as the last step, button **Start syncing**; the step label counts two steps | §7.4 |
| Merge line (2026-12-29) | §7.4's: what is only in the folder is uploaded | §7.4 |
| Account page | header, Folder card, Storage card, Transfers (downloads only), Recent activity | §5.1, §5.7 |
| One more line in the Folder card (`caption`, `muted`) | only for an account that hasn't agreed to both ways, with **Sync both ways…** (2026-12-29) | §2 |
| Folder card | the path, and how many files are on this computer while the first sync runs; no **Choose folders** and no count of folders before M5, and **Open folder** in its place in `disk_full` (2026-12-29) | §5.1 |
| Pause and Resume (2026-12-29) | **Pause** in the header, and the state Paused with **Resume** | §5.2 |
| Dialogs about another folder or a new OneDrive (2026-12-29) | what is only in the folder is uploaded; for an account that only downloads: "What is only in this folder stays only here, because this account only downloads." | §5.2 |
| States | all of §5.6 except `others_can_write`'s words "and what they put there would be uploaded as yours" (then: "so Asya Drive doesn't sync into it"); Offline, Signed out, keyring and password store, OneDrive replaced, Setup not finished | §5.2, §5.6 |
| Setting up again | the Folder step only | §5.6 |
| Safety stop | the remote side, with **Keep them here** | §6 |
| Banners | no usable trash, little space, files that can't sync, Live Photos | §5.3 |
| Files that can't sync | `rename_there`, `name_taken_here`, `unreadable`, `not_as_listed`, `still_here`, `changed_in_trash`, `try_later`, `in_use`, and "Good to know" without `links` and `special` | §10.6 |
| A file changed on both sides | both copies are kept here; an activity row "Conflict · both kept", which leads to the page of §10 since M4 | §5.1 |
| Settings | Accounts gains Folder (**Open** only) and In the trash | §9.4 |

### 17.2 M4, two-way sync

| Part | New in M4 | Defined in |
| --- | --- | --- |
| Transfers, activity | uploads | §5.7 |
| Safety stop | both sides, all choices, the link to Settings › Sync | §6 |
| Banners | OneDrive full, conflicts, watch limit | §5.3 |
| Pages | **Conflicts**; every group of §10.6 except `like_unsynced` and `only_here` | §10 |
| Settings | the Sync tab with Safety and Skipped files; the computer's name for conflict copies; **Move…** | §9.2–§9.4 |
| Signing out | the count of changes not uploaded yet | §9.4 |

### 17.3 M5, selective sync

| Part | New in M5 | Defined in |
| --- | --- | --- |
| Add an account | the step **Choose folders** after Folder | §7.5 |
| **Choose folders…** | on the Folder card, in `disk_full`, in Settings › Accounts | §5.1, §8 |
| Setting up again | the second step | §5.6 |
| Groups | `like_unsynced`, `only_here` | §10.6 |

**With M6**: Metered, every notification of §11.1, start at login, the tray, the Network
settings, diagnostics. Until then the states are on the page and in the sidebar only.

**Icons to bundle** (Lucide, as §15's; each in the milestone that first shows it): M3 `folder`,
`folder-x`, `hard-drive`, `refresh-cw`, `arrow-down`, `trash`, `file`, `files` (both copies kept),
`pause`; M4 `arrow-up`; M5 `users`, `notebook`; M6 `check` (the combo box). (2026-12-29: `trash-2` is called `trash` in the
Lucide version we bundle.)

**Written with M3** (2026-12-29), as the daemon syncs both ways since then: the uploads among the
transfers and the activity, both sides of the safety stop, the banner of a full drive, and every group of
§10.6. The page **Conflicts** followed on the same day. The watch limit and the Settings of M4 wait for their
members of the daemon.

### 17.4 What the core still has to provide

By milestone; names are indicative where no section defines them. **The members for M3 are in
`crates/ipc` since 2026-12-29**, which has their final names and shapes; the engine does not report the
number of changes being applied and the bytes in the trash yet. The rows for M3 stay as the record of
why each exists.

| For | Needed | Used in |
| --- | --- | --- |
| M3 | `ProposedSyncRoot`, `CheckSyncRoot` with counts, space, trash and the new reasons, `FinishSetup`, `LocateFolder`, `DownloadAgain`, and `ContinueWithFolder(account, files, more)` (`mark_again`) | §5.2, §5.6, §7.8 |
| M3 | `AccountState` values `up_to_date`, `getting_ready` (with which phase), `syncing`, `offline`, `folder_problem{reason}`, `disk_full`, `setup_again`, `waiting` (from the tree's problem, with `retry_at`), `database`, `database_newer`, `safety_stop` | §5.6, §5.7 |
| M3 | The disk's absence told apart from a deleted folder: whether the file system recorded for the folder is mounted anywhere. Today both are `Missing` or `Replaced`; until then the window uses those rows | §5.6 |
| M3 | A folder emptied told apart from one that lost only its marker: today both are `Unmarked` | §5.6 |
| M3 | A folder on a read-only file system told apart from other failures when the root is opened | §5.6 |
| M3 | Transfers, counts, bytes left, last sync, activity with grouping | §5.4, §5.7 |
| M3 | `SyncIssues` and its three other members; each file's group, `since` and `retry_at` kept over restarts | §10.5, §10.6 |
| M3 | Files kept as OneDrive sends them, marked as such, and Live Photos told apart from the others | §10.6 |
| M3 | The bytes Asya Drive put in the trash, per disk, less what is no longer there | §5.6, §9.4 |
| M3 | `TrashProblem` per account, with the count of changes waiting and the command | §5.3, §7.4 |
| M3 | Nothing synced after a `TreeNotice` until the user finished the steps, and whether the account had a folder | §5.6 |
| M3 | The members of the safety stop, with "keep them here" while only downloading, and the count still being confirmed | §6 |
| M3 | `OpenSyncRoot` and `ShowInFolder` with `NotShown`'s results | §5.8 |
| M3 to M5 | The `Page` values of the new pages for `ReportView`: `safety_stop`, `files`, `activity` (M3), `conflicts` (M4), `choose_folders` (M5); `AccountDetails` with the folder's fields | §4.5, §9.7 |
| M3 | Shared folders and notebooks from the listing, which leaves them out today | §8.1, §10.6 |
| M4 | `quota_full` with its count, the watcher's mode and `WatchLimitCommand`, `Conflicts` and `ResolveConflict`, pending changes (§4.5), the settings of §9.3 | §5.3, §9, §10 |
| M5 | `PreviewSelection`, `ApplySelection`, `partly`, folders waiting to be removed, and which folders are not on this computer when setting up again | §8.3, §8.8, §5.6 |
| M6 | `SetStartAtLogin` with every answer, and the time of the last sync for the 24-hour notification | §9.2, §11.1 |

## 18. Google Drive beside OneDrive (2026-12-29)

Decided by ux-designer after the owner's decision that the first release has both. Where this section
and an older sentence disagree about an account of Google's, this one holds. What Google does is taken
from its pages as ARCHITECTURE §5 cites them; what nobody has seen on a real account is in §18.13.

### 18.1 Decisions

- **The provider is asked first, on a page of two rows that go on with one click** (§18.2): two
  answers need no selection and no **Continue**. The page is not a numbered step: it is a fork, and
  the steps after it are the same three for both.
- **OneDrive stands first**: it needs nothing but a sign-in. The row of Google Drive says that it needs
  a setup, so nobody starts it unaware.
- **Making the client is part of "Sign in", not a step of its own** (§18.3): one page with three
  numbered tasks, because the user goes back and forth between it and the browser. A wizard would hide
  the task they are at.
- **The file Google offers for download is the first way, typing the ID and the secret the second.**
  This settles the open idea. One file cannot be mixed up or cut short, tells a wrong kind of client
  before anything is sent, names the project for the next task, and keeps the secret off the clipboard.
- **"Client" is the word, as on Google's pages**, never "key": Google's console also makes "API keys",
  which are the wrong thing here.
- **Personal mode is the way shown**; the ordinary project is behind one link: it has twice the
  tasks and brings Google's warning.
- **Why is said in two sentences, what Google learns behind one click** (§18.3). Nothing is played
  down: it is a nuisance, and the reason is that Google has not reviewed Asya Drive.
- **No duration and no price are named**: nobody has measured the first, and the second is Google's.
- **While the browser is open the window can explain Google's page** (§18.4): Google keeps most
  refusals on its own page, so a silent window would be all the help there is.
- **A Google Drive API that is off does not undo the sign-in** (§18.5): it is one switch, and the
  account goes on by itself.
- **A new secret for the same client needs no browser** (§18.7): the saved sign-in stays good.
- **The secret goes from the window to the background service through a file descriptor, never in a
  message** (§18.11): programs that listen on the session bus could read it there. Password stores that
  take secrets in the clear are refused for the same reason (§2).
- **New accounts are named after the service**, "OneDrive" and "Google Drive", an organisation's still
  after the organisation: "Personal" twice would say nothing now. Names that exist stay.
- **The provider's name is written where it belongs to the account, by one rule** (§18.9).
- **No logo of either company** (§18.10): §2's rule stays; names in text are enough.
- **Deleting a document's link asks before the document goes to the trash on Google Drive** (§18.8;
  changed the same day after a review). A link holds nothing of the document, and it can go without
  anybody meaning the document: moved to the desktop, converted, removed by a script. Without an answer
  the document stays, and the link doesn't come back by itself.

### 18.2 Choosing the service

Shown when `Providers` has two or more entries; with one, the flow starts at its sign-in as before.
**Add account** and Ctrl+N open it. The flow's column (§7.1), no step label.

- Title **Which drive do you want to add?**, no body.
- A card with one row per provider (`rowHeight`, at least `pointerTarget`; `divider` between): a neutral
  `cloud` in a `chip`, the name (`body` 600), a `caption`, `chevron-right` at the right.

| Row | Caption |
| --- | --- |
| OneDrive | Personal, work or school account |
| Google Drive | Needs a one-time setup on Google's website |
| one this window doesn't know | none; it can't be chosen: "This window is older than the background service. Close it and open it again." |

A click, Enter or Space goes on. The rows are one stop for Tab with Up and Down inside; the first has
the focus. Accessible name "{name}", description the caption.

**The way back.** The pages where a sign-in is prepared (OneDrive's Ready, §18.3) have the secondary
button **Back** at the right of the bottom bar, and Esc is Back there; on the choosing page Esc is
**Cancel setup**. Back keeps what was typed and the chosen file until the flow is left, and the focus
returns to the row that was chosen. There is no Back once an attempt runs (**Cancel** ends it first)
or an account exists. **Use another account** (§7.4) returns to the same provider's page, not here.

| Page | Bottom bar left | Bottom bar right | Esc |
| --- | --- | --- | --- |
| Which drive | Cancel setup | none | Cancel setup |
| OneDrive, Ready | Cancel setup | Back | Back |
| Google Drive, ready (§18.3) | Cancel setup | Back, **Sign in with browser** | Back |
| Waiting, errors | as §7.1 | as §7.1 | as §7.1 |

The steps stay "Step 1 of 3" (Sign in), 2 (Folder), 3 (Choose folders), for both.

The welcome page's body becomes: "Asya Drive keeps a folder on this computer in step with your OneDrive
or Google Drive. It works quietly in the background. Anything Asya Drive removes goes to the trash or
the recycle bin first."

### 18.3 Google Drive: ready to sign in

Step "Step 1 of 3". Title **Sign in to Google Drive**. Body: "Google reviews apps before it lets them
reach a whole Drive, and it hasn't reviewed Asya Drive. Until it has, you make your own access on
Google's website, once. Google calls it a client."

Under it the expander **Why, and what does Google learn?**, closed:

> - Google sees that a client you made reads and changes your Drive, and that the program is called
>   Asya Drive. It sees which of your Drive's files are read and changed, as with any app you allow.
>   It learns nothing about other files on this computer.
> - The people who make Asya Drive learn nothing. The app talks to Google directly from this computer.
> - The client is yours: it is in your Google Account, and its secret is kept in this computer's
>   password store. If you delete it at Google, syncing stops and your files stay.
> - You can take the access back at any time: [Google's page of connected apps].

Then three cards (`radiusCard`, padding `space4`, `space3` apart), each with its number in a `subtle`
circle (`chip`), a `heading`, one or two sentences (`small`, `textSoft`) and its buttons under them:

| # | Heading | Text | Buttons |
| --- | --- | --- | --- |
| 1 | Make your client | In Google's page, use the account whose Drive you want. Choose the application type "Desktop app", accept the terms and select Continue. | secondary **Open Google's page**, quiet **Copy address** |
| 2 | Give it to Asya Drive | Google then shows "OAuth client created". Select Download JSON there and choose the file here. Google shows the secret only this once. | secondary **Choose file…**; the expander **Enter the ID and secret instead** |
| 3 | Switch on the Google Drive API | Google keeps it off until you do. Check that the page shows {the same project \| the project {project}}, then select Enable. | secondary **Open Google's page**, quiet **Copy address** |

- **Any order works and none is locked.** A card whose button was used shows "Opened" (`caption`,
  `muted`) and never "Done": the window can't know what happened in the browser. Only card 2 has a
  result.
- **Sign in with browser** is the primary button in the bottom bar, where it stays in sight at 640×480.
  It is disabled until there is a client; its accessible description and the `caption` left of the
  buttons then read "First choose the client file." (left out below 760 px, where the description
  stays).
- The addresses are fixed in the program (ARCHITECTURE §5, Personal mode's steps 1 and 4) and opened
  through the portal as §7.3's; when that fails: toast "Asya Drive couldn't open a browser. Copy the
  address instead." The names of Google's buttons are written as Google writes them.
- Below the cards one quiet link: **For several accounts or an organisation** (below).
- When another Google account exists, card 1 begins with the quiet button **Use the client of
  {account}** (with several, a combo box "Use a client you already gave"), and the text "A client made
  the way described here works only for the account that made it." It fills card 2; the secret stays in
  the background service.

**The file.** The desktop's chooser, filtered to JSON files with "All files" beside it. The file may
also be dropped anywhere on the page, and its whole text pasted into either field below counts as the
file. It is read when it is chosen, at most 64 KiB, once: only the kind of client, its ID, its secret
and its project's name are taken; every address in it is ignored. The result is one line in card 2,
announced:

| Result | Line |
| --- | --- |
| A desktop client | success icon, "Client {the first 12 characters}… is ready." · quiet **Change**. Then (`caption`): "Delete the downloaded file once you're signed in: whoever has it has your secret." |
| A client of another type | That client isn't for a desktop app. Make another one and choose "Desktop app" as its type. |
| A service account's or an authorized user's file | That file isn't a client's. In Google's page choose the application type "Desktop app"; not a service account or an API key. |
| No secret in it | That file has no client secret. Make another client and select Download JSON before you close Google's message. |
| Not such a file, too large, or not readable as text | Asya Drive can't find a client in that file. Its name usually starts with "client_secret". |
| The system refuses to read it | Asya Drive couldn't read that file. **Show details** |

An error line is `danger` with its icon; what was chosen before stays in use, and the line then ends
"Asya Drive keeps the client you chose before."

**By hand.** Fields **Client ID** (placeholder `….apps.googleusercontent.com`) and **Client secret**
(typed text hidden, with an icon button **Show**), checked `checkDelay` after typing and when the focus
leaves; an empty field says nothing until **Sign in with browser** is wanted. Spaces around are taken
off.

| The background service says | Under the ID | Under the secret |
| --- | --- | --- |
| empty | Enter the client ID. | Enter the client secret. |
| the two are mixed up | This is the client secret. The ID ends with .apps.googleusercontent.com. | This is the client ID. The secret is the other value Google shows. |
| quotation marks around it | Leave out the quotation marks. | Leave out the quotation marks. |
| not an ID of Google's | A client ID ends with .apps.googleusercontent.com. Copy the whole of it. | |
| partly hidden (stars or dots) | | Google hides a part of this secret. In the client's page add a new secret and copy it, or make another client. |
| characters that don't belong | This has characters no client ID has. Copy it again. | This has characters no client secret has. Copy it again. |

When both are right, the line of a desktop client shows. It means only that their form is right: whether
Google knows the client shows at the sign-in, and the page never claims more.

**For several accounts or an organisation** opens a dialog (`dialogWidthLarge`) of the same name:
"This client works for more than one account. It takes more steps, and unless it is only for your
organisation, Google warns at the sign-in that it hasn't verified the app." Then a numbered list, each entry with the quiet link **Open**:

1. **Make a project.** Give it a name and select Create. It can take a few minutes.
2. **Switch on the Google Drive API** in that project.
3. **Describe the app** under Branding: any name, such as "Asya Drive", and your address. Choose
   "External" as the audience, or "Internal" if only your organisation's members will use it.
4. **Choose what it may do** under Data Access: add the scope `https://www.googleapis.com/auth/drive`
   (with **Copy**) and save. Not needed for "Internal". (§18.13 may remove this entry.)
5. **Publish it** under Audience: select Publish app. Without that every sign-in ends after 7 days.
   Not needed for "Internal".
6. **Make the client** under Clients: select Create Client, choose "Desktop app", and download the file.

Foot: "In every page, check that the project at the top is the one you made." Button **Close**. The
addresses are ARCHITECTURE §5's.

**Keyboard.** Tab goes: expander, card 1's buttons, card 2's (file, expander, fields), card 3's, the
link, then the bar. Focus starts on **Open Google's page** of card 1, and on **Sign in with browser** when
there is a client already. Each card is a group, "Task 1 of 3: Make your client". After the file was
chosen the focus is on **Choose file…** (now **Change**), so the reader hears the result there.

### 18.4 Waiting, and what Google's page says

§7.3's Waiting with this body: "A sign-in page from accounts.google.com opened in your browser. Choose
the account whose Drive you want. If Google shows a box for Google Drive, tick it. Come back here when
you're done." For an account that signs in again: "Choose {email}." **Copy sign-in address**, **Open it
again** and **Cancel** as §7.3 and §15.11.

Under them the quiet expander **What does Google's page say?** is there from the start. It lists in this
order, most likely first; each row (`rowHeightCompact`, `chevron-right`) is what stands on Google's page
after "Error":

| Row | Shows |
| --- | --- |
| Google hasn't verified this app | the note below, in place |
| access_denied | "Your account isn't on the project's list" (§18.5) |
| invalid_client | "Google doesn't know this client" |
| client_user_mismatch | "This client belongs to another account" |
| redirect_uri_mismatch, invalid_request | "This client isn't for a desktop app" |
| org_internal | "This client is for an organisation's members" |
| admin_policy_enforced | "Your organisation blocked this sign-in" |
| deleted_client | "This client was deleted" |
| Something else | the second note below, in place |

- The rows come from the crate's list (`GOOGLES_PAGE`) and this table's order; a code without a row
  here stands before "Something else" under its own name.
- A row shows the error page of §18.5 for that meaning **while the attempt goes on**: the page has the
  secondary button **Back to waiting** in place of **Try again** (Esc too). An answer from the browser
  meanwhile wins. **Change client…** and a sign-in started anew end the attempt.
- The unverified note: "That is about the client you made yourself: Google hasn't looked at it. If you
  made it, go on past the warning with the link in it. If you didn't, close the page."
- The other note: "Go back in the browser, or select Open it again. If Google keeps refusing, make
  another client; the details Google shows help when you report the problem."
- These rows are the user's word, so no details text exists; **Show details** is left out.

The keyring pages, the browser's reply page and Success are §7.3's. On the reply page "Microsoft said:"
is "Google said:".

### 18.5 Every error at the sign-in

Same layout as §7.3. The rows of §7.3 for the password store, the keyring, time, being offline, waiting,
unreadable answers, local failures, already added, different account and the two limits are the same with
Google's names (§18.9). "Try again" starts the browser again with the same client. **Change client…**
returns to §18.3 with the focus on card 2 (in a dialog, to the fields of §18.7). Every page has **Show
details** when there are details.

| `code` | Circle, icon | Title | Body | Actions |
| --- | --- | --- | --- | --- |
| `declined` | `subtle`, `log-in` | Sign-in was cancelled | On Google's page the access wasn't allowed. Nothing was changed. | **Try again** |
| `not_a_test_user` (§18.4 only) | `warningTint`, `shield-alert` | Your account isn't on the project's list | Your project is still in "Testing", where Google lets in only accounts on its list of test users. Select Publish app on the Audience page, or add {the account} there, then sign in. | Open Google's page, **Try again** |
| `client_not_found` | `warningTint`, `triangle-alert` | Google doesn't know this client | The client ID may not have been copied whole, or its project is gone. Give Asya Drive the client again. | Try again, **Change client…** |
| `client_secret_wrong` | `warningTint`, `triangle-alert` | The client secret is wrong | Google knows the client and doesn't accept its secret. Add a new secret in the client's page and enter it, or choose the file of another client. | Open Google's page, **Change client…** |
| `client_deleted` | `warningTint`, `triangle-alert` | This client was deleted | Google also deletes clients that weren't used for six months. It can be restored in the Clients page for 30 days; otherwise make another. | Open Google's page, **Change client…** |
| `client_missing` | `warningTint`, `triangle-alert` | Asya Drive doesn't have your client any more | Your password store has no client for this account. If it is still in the Clients page, add a new secret there and enter it, or choose the file of another client. | Open Google's page, **Change client…** |
| `client_type_wrong` | `warningTint`, `triangle-alert` | This client isn't for a desktop app | Its type can't be changed. Make another client and choose "Desktop app" as its application type. | Open Google's page, **Change client…** |
| `client_of_organisation` | `warningTint`, `shield-alert` | This client is for an organisation's members | Its project is "Internal", and this account isn't a member. Sign in with the organisation's account, or make a client of your own. | Try again, **Change client…** |
| `client_of_another_account` | `warningTint`, `triangle-alert` | This client belongs to another account | A client made for personal use works only for the account that made it. Sign in with that account, or make one with this account. | Try again, **Change client…** |
| `blocked_by_policy` | `warningTint`, `shield-alert` | Your organisation blocked this sign-in | Its rules don't allow this client to use Google Drive. Your administrator can allow it: they need the client ID, which is in the details. | Copy details, **Try again** |
| `permissions_not_granted` | `warningTint`, `shield-alert` | Asya Drive didn't get access to your Drive | Google's page has a box for Google Drive, and it wasn't ticked. Try again and tick it. | **Try again** |
| `different_account` (signing in again) | `warningTint`, `triangle-alert` | That's a different account | §7.3's sentence. | **Try again** |
| `provider_error` | `dangerTint`, `circle-alert` | Sign-in didn't work | Google answered with an error. The details below say what it was. | Copy details, **Try again** |
| `sign_in_again`, `sign_in_expired`, `client_secret_replaced_or_gone` | | | none at the sign-in; they come from a saved one (§18.6) | |

**Open Google's page** opens the page the sentence names: Audience for the first, Clients for the
others, and card 1's page for `client_type_wrong`. The secret is never in details; the client ID is,
as it is no secret.

**`api_not_enabled`: the account exists, one switch is missing.** The sign-in worked, so the account is
added as "Setup not finished" and the flow shows this before the Folder step, without a new number:

- Circle `warningTint`, icon `triangle-alert`. Title **Switch on the Google Drive API**. Body: "You're
  signed in as {email}. Google only waits for the switch in your project{ {project}}. Select Enable on
  its page; it can take a few minutes until it works."
- **Open Google's page**, **Check again**; the first is the primary button until it was used, then the
  second. Caption with a small spinner: "Asya Drive also checks by itself." It does so every 20 seconds
  while the page shows, and more seldom, as after any error of the service, when it doesn't.
- When it works the Folder step opens. **Cancel setup** removes the account as §7.1 says; leaving or
  closing keeps it, and **Continue setup** returns here.

**When Google has said that the sign-in will end** (`will_end`), the Folder step has an info banner under
the address: §18.6's sentence for a sign-in that ends. It holds nobody up.

### 18.6 A Google account that needs something

The states of §5.2 with these rows, for the account page, and in the dialog **Sign in to {account}**.
With a folder every detail ends "Your files are safe." and **Open folder** comes first; without one the
titles "Sign in to keep syncing" read "You're signed out". Circle and icon as the matching rows of §18.5;
`log-in` for the first four.

| Reason | Title | Detail | Buttons |
| --- | --- | --- | --- |
| `ended` (`sign_in_again`) | Sign in to keep syncing | Google ended the sign-in for {email}. That happens when the access is taken back, after a new password, or when it wasn't used for six months. | **Sign in** |
| `expired`, `time_limit` | Sign in to keep syncing | You allowed the access for a limited time, and that is over. Sign in to allow it again. | **Sign in** |
| `expired`, `testing_or_time_limit` | Sign in to keep syncing | The sign-in for {email} was good for 7 days. Either your project is in "Testing", or you allowed the access for a week. If it is the project, select Publish app on its Audience page first; the next sign-in then lasts. | Open Google's page, **Sign in** |
| `expired`, `testing_or_taken_back` | Sign in to keep syncing | The sign-in for {email} ended after about a week. Either your project is in "Testing", where that always happens: select Publish app on its Audience page first. Or the access was taken back, by a new password for example. | Open Google's page, **Sign in** |
| `account_mismatch`, `missing`, `permissions_not_granted`, `blocked_by_policy` | as §5.2, `permissions_not_granted` with §18.5's words | without Microsoft's approval wording | as §5.2 |
| `client_secret_replaced_or_gone` | Google refuses your client | It worked before: its secret was replaced or switched off, or the client was deleted. If it is still in the Clients page, enter its new secret; otherwise make another client. | Open Google's page, **Change client…** |
| `client_deleted` | This client was deleted | §18.5's sentence. | Open Google's page, **Change client…** |
| other refusals of the client | §18.5's title | §18.5's sentence | §18.5's, with **Change client…** |
| `api_not_enabled` (a state that waits, not signed out) | The Google Drive API is off | Google switched it off for your project{ {project}}, or it was never on. Switch it on, and syncing goes on by itself. | Open Google's page, **Check again** |

- There is no built-in client at Google, so **Sign in with the built-in ID** never shows there.
- **Signing in again** uses the saved client: no file is asked for. Google's page is given {email};
  another account is refused with nothing stored (§2).
- **A sign-in that will end** has an info banner from the start, which stays until it is another
  sign-in: "This sign-in ends on {d MMM}. " and then for `time_limit` "You allowed the access until
  then." or for `testing_or_time_limit` "Your project may be in "Testing": select Publish app on its
  Audience page, then sign in once more." · **Open Google's page** (only for the second), **Sign in**. With two days left it
  is a warning, still not a notification: that comes when it has ended (§11.1's row "Signed out"). In
  §5.3's order it stands after "little space".
- **A service this version doesn't work with** (`provider_not_offered`: Google is switched off, or an older
  version was installed again), for an account of any service. Circle `warningTint`, icon
  `cloud-exclamation-point`, title "This version of Asya Drive can't sync {service}", detail "The account,
  its sign-in and your files are kept as they are, for a version of Asya Drive that can." Only **Open
  folder**: checking, signing in or finishing the setup would give the same answer. At a sign-in the same
  title without **Try again**; for a new account "Update Asya Drive, or add an account of another
  service." In the Storage card: "This version of Asya Drive doesn't work with {service}."
- `api_not_enabled` stands with `drive_not_found` in §5.6's order; sidebar "Needs attention".

### 18.7 Settings › Accounts for Google

- **Advanced → Google client**: the ID, middle-elided with the full one as tooltip, and **Change…**.
  There is no "Built-in". The words **How to make one** open §18.3's three tasks read-only.
- **Change…** (dialog, `dialogWidthWide`), title **Change the Google client of {account}**. Body: "Choose
  the file of a client, or enter its ID and secret." **Choose file…**, then the two fields of §18.3, the
  ID filled in, the secret empty with the focus. Caption, by what is in the ID field:
  - the same ID: "Only the secret changes. You don't have to sign in again." Primary **Save**.
  - another ID: "You'll sign in again with it, as {email}. Until that works, Asya Drive keeps using the
    current client." Primary **Save and sign in**.
- **Save** tests the new secret with Google at once ("Checking with Google…", both buttons busy). Good:
  the dialog closes, toast "New secret saved", the account goes on. `client_secret_replaced_or_gone`:
  "Google doesn't accept this secret. The old one is still saved." under the field. If the sign-in itself has
  ended (`sign_in_again`, `sign_in_expired`) the secret is right and saved, and the dialog goes on to
  the browser. Offline or waiting: "Asya Drive couldn't check it with Google, so nothing was changed.
  {reason}" with **Save** again.
- A tip in the help: "A client can have two secrets at once. Add the new one, save it here, then switch
  the old one off."
- **Sign out** says for Google, after §9.4's body: "Its client secret is deleted from this computer
  too. To add the account again you need the client's file or a new secret. Asya Drive stays on
  [Google's page of connected apps] until you remove it there; that also signs out your other
  computers that use this client."
- The entry in the password store is labelled "Asya Drive: Google Drive sign-in for {email}".

### 18.8 What is different in a Google account

**Proposed folder**: `~/Google Drive`, then " (2)" as §7.4. **Identity line**: "{email} · Google Drive";
with two providers OneDrive's reads "{email} · OneDrive, personal account" or "…, work or school
account". What Asya Drive reads of a Google account doesn't tell a personal one from an organisation's, so
nothing is said of it.

**What the user sees, and where.** Groups are §10.6's; **Open on Google Drive** (quiet, in a row) opens
the item, or its folder where the name is the matter, at an address the background service builds from
the checked id. It is no exception to "Asya Drive opens no file": it is a page in the browser.

| What | Where | Words |
| --- | --- | --- |
| **Documents** (Docs, Sheets, Slides, Forms and others only Google opens) | Good to know, group `documents`, rows with **Open on Google Drive**; and once a news banner (§5.3) | {n} Google documents open in the browser. "They have no file to download, so this folder holds a link to each. You can move and rename a link. If you delete one, Asya Drive asks before the document goes to the trash on Google Drive." |
| **A document whose link was deleted here** | To fix, `link_deleted`, until answered; one notification for all of them (M6) | {n} links to Google documents were deleted here. "The documents are still on Google Drive. Nothing of them is on this computer, so Asya Drive asks before it moves them to the trash there, where they stay for 30 days." Rows: **Bring back link** and **Move document to trash**; for all: **Bring back all links** (the default) and **Move all to trash…**, which asks once more with the number |
| **A link whose document is in the trash** | To fix, `link_in_trash`, until the document is back or the link is deleted | {n} links open documents that are in the trash on Google Drive. "Google deletes them there for good after 30 days. Restore a document to keep it: that also restores its folder, with everything that went to the trash with it. If you don't need it any more, delete the link." Rows: **Restore document**; for all: **Restore all**; and **Open Google Drive's trash**. While the account only downloads there is no **Restore** button; the way is Google Drive's trash. When Google refuses (`not_restored`): "Google Drive didn't restore this document. Open its trash and restore it there.", without **Restore document** in that row |
| **A copy of a link** | Good to know, `link_copy` | {n} links are copies. "They open the same document as the first link. Renaming, moving or deleting a copy changes nothing on Google Drive." When the document is gone: "The document this link opens is no longer on Google Drive." |
| Encrypted files | Good to know, `encrypted` | {n} encrypted files open only in the browser. "Your organisation encrypts them, and only Google's website can open them. This folder holds a link to each." |
| **An item in several folders** | Good to know, `several_folders` | {n} items are in several folders on Google Drive. "Each is shown in one folder here. An edit counts in all of them. To move or delete one, use Google Drive; if you do it here, Asya Drive puts it back." |
| **Equal names of folders in one folder** (files come with a number since 2026-12-31, ARCHITECTURE §6) | To fix, `rename_there`; every one of them is listed, none is chosen | §10.6's title. Reason: "{n} items in this folder have this name. Linux allows only one. Rename them on Google Drive." For a document and a file: "The link to a document of the same name is called this too. Rename one of them." |
| **Names Linux refuses** | To fix, `rename_there` | "The name has a /, which separates folders on Linux." · "The name is empty." · "Linux uses this name for folders." (`.`, `..`) · "The name has a character no file can have." (NUL) · "The name is too long for Linux.", each with "Rename it on Google Drive." |
| **The trash for 30 days** | wherever a removal at Google is named | "the trash on Google Drive, where they stay for 30 days"; never "trash" alone, see §18.9 |
| **A change overtaken in the same moment** | To fix, `overtaken`, until **Got it**; banner of §5.3 as the conflicts' | {n} files changed in two places at the same moment. "Your version from this computer is in place. The other one is in the file's version history on Google Drive, which usually keeps it for 30 days." Rows: **Open on Google Drive** |
| The same, when Google's history can't say | Good to know, `maybe_overtaken`, until **Got it** | {n} files may have changed at the same moment. "Your version is in place. If something is missing in one, look at its version history on Google Drive." |
| A new file went to the trash with its folder | To fix, `took_along`, until **Got it** | {n} files went to the trash with their folder. "Someone added them while the folder was being deleted. They are in the trash on Google Drive for 30 days; restore them there if you need them." Button **Open Google Drive's trash** |
| The folder could be taken out again | activity only | "Kept: something new was in it" |
| Something left My Drive but still exists | To fix, `left_drive`, button **Leave them here** | {n} files are no longer in your Google Drive. "Your copies stay here and no longer sync. Delete them if you don't need them." Rows: "It still exists on Google Drive, but not among your files there.", or for one Google doesn't show at all (`gone`): "It was deleted there for good, or you no longer have access to it." |
| Files the owner doesn't let others download | Good to know, `not_offered` | {n} files can't be downloaded. "Their owners don't allow it. You can open them on Google Drive." |
| Taken for malware or spam | To fix, `refused` (§10.6) | in the row, as §10.6 with "Google says it holds malware or spam" |
| Downloaded by too many | Waiting, `try_later` | {n} files can't be downloaded now. "Google Drive doesn't give them at the moment, usually because too many people downloaded them lately. Asya Drive tries again {at {time} \| by itself}." |
| Shortcuts | Good to know, `not_supported` | {n} shortcuts aren't synced. "Asya Drive doesn't follow shortcuts. What they point to isn't affected." |
| A folder whose contents are hidden | Good to know, `hidden_contents` | {n} folders don't show what's in them. "You don't have access to their contents. Asya Drive leaves these folders alone." |
| **Shared with me, shared drives** | under the tree of Choose folders only (§19.5) | never a group: there can be thousands, and nobody missed them |

- **A document is counted as a file, not by size**: "0 bytes" would look like a loss.
- **Editing a link's own text never changes the document, and nothing written there is lost**: what the user
  wrote is kept beside it as a conflict copy and uploaded as an ordinary file, and Asya Drive makes the link
  again (ARCHITECTURE §5). It is told as every conflict copy is.
- A deleted link counts for the safety limits only when its document is to go to the trash. **Move all to
  trash** is an answer already and doesn't stop at the limit a second time.
- `overtaken` and `took_along` give one notification, as conflicts do: "{n} files changed in two
  places at the same moment", "Both versions exist. One is in the version history on Google Drive." and
  "{n} files went to the trash with their folder", "They can be restored on Google Drive for 30
  days.", each with **Review** (M6).
- Renames and moves that were overtaken by a later one say nothing: the later one is what both see.

**The Storage card.** Google's figure counts more than Drive, so:

| Case | What shows |
| --- | --- |
| always, under the bar (`caption`, `muted`) | "Google counts Drive, Gmail and Photos together. {drive} of it is in Drive." (the second sentence when known) |
| almost full | Your Google storage is almost full: {free} left. |
| full | Your Google storage is full. Free up space in Drive, Gmail or Photos, or get more from Google, to add files. |
| over the limit | Your Google storage is {over} over its limit. (then as above) |
| from almost full on, and 100 MB or more in Drive's trash | one more `caption`: "{trash} is in the trash on Google Drive. Emptying it there frees the space." |
| no limit | Google doesn't report a storage limit for this account. |

The banner of a full drive (§5.3): "Your Google storage is full, so {n} files wait to be uploaded. They're
safe on this computer, and downloads go on. Free up space in Drive, Gmail or Photos (the trash on Google
Drive counts too) or get more from Google." The space a download needs is Drive's own sum of files, never
this figure.

### 18.9 The provider's names in the texts

**The rule.** A text about an account takes four words from its provider, in one place in the window's
Rust side (`Service`) and one in the background service for notifications. A
sentence with "OneDrive", "Microsoft" or "recycle bin" written into it is a mistake unless the list
below has it. A provider the window doesn't know is "your cloud drive", "the service" and "its trash".

In the window that place is `app/src/accounts/service.rs` (2026-12-29); the tests look for the three words
in everything an account of another service shows, reads out and copies.

| Word | OneDrive | Google Drive | Stands for |
| --- | --- | --- | --- |
| {service} | OneDrive | Google Drive | the files, the website, the account's drive: "Your {service} folder is missing", "Nothing was deleted on {service}" |
| {company} | Microsoft | Google | who answers, waits, signs in: "Can't reach {company}", "{company} ended the sign-in", "Waiting for {company}" |
| {bin} | the OneDrive recycle bin | the trash on Google Drive | where a deletion there ends |
| {storage} | OneDrive | Google storage | "Your {storage} is almost full" |

- "Your OneDrive" becomes "your {service}": "Listing what's in your Google Drive."
- **"Trash" needs its place in a Google account**, as both sides have one: "the trash on this computer",
  "the trash on Google Drive". In OneDrive accounts "trash" and "recycle bin" stay as they are.
- Buttons: **Move to recycle bin** is **Move to trash on Google Drive**. The activity's "Moved to recycle
  bin" is "Trashed on Google Drive".
- The sidebar's second line stays without the provider (§15.11: it was cut); the accessible name of a row
  says it, "{name}, {service}, {state}", and leaves it out when the name is just that.
- The conflict page's "OneDrive version" is "{service} version".
- **Texts for no account or several** (welcome, General and Sync in Settings, About, the desktop file, the
  first notification of a kind) say "OneDrive or Google Drive" once where a name helps and "your drive" or
  "the cloud" after that. Until a Google account can be added, they name OneDrive only. Settings › Sync: "…or your drive suddenly looks empty"; "on this computer and in
  the cloud".
- Codes and D-Bus names do not follow the rule; nobody reads them.

**The exceptions: these stay as they are, and show only for a OneDrive account.**

1. The sign-in's own things: "login.microsoftonline.com", Microsoft Entra and its settings, `AADSTS`
   numbers, the administrator's request and its address, "Your organisation has to approve Asya Drive".
2. "Personal, work or school account", and "personal account" and "work or school account" anywhere.
3. The built-in client ID: Asya Drive has one at Microsoft only.
4. "This account has no OneDrive yet" and "Your OneDrive was replaced" with its dialog. (Google's
   counterpart, another root folder for the same account, takes the same page with {service}.)
5. Names OneDrive forbids: the groups' and reasons' sentences on characters, reserved names, spaces,
   capitals, 255 and 400 characters. Google takes such names, so a Google account never has them.
6. Live Photos, OneNote notebooks, files OneDrive sends differently (`as_served`), "checked out".
7. The limits: 250 GB a file at OneDrive; at Google 5 TB, "Google Drive takes files up to 5 TB."
8. How long things are kept: "up to 30 days" and an organisation's own time at OneDrive; "30 days" at
   Google.

And these only for Google: §18.3 to §18.8.

### 18.10 Names and logos of Google and Microsoft

Checked at the companies' own pages on 2026-12-29: [Google Drive
branding](https://developers.google.com/workspace/drive/api/guides/branding), [Google
sign-in branding](https://developers.google.com/identity/branding-guidelines), [Microsoft's trademark
guidelines](https://www.microsoft.com/en-us/legal/intellectualproperty/trademarks) and [Google's rules for an
app's name](https://support.google.com/cloud/answer/15544987).

- **Names in plain text, whole and unchanged**: "Google Drive" ("Always refer to Google Drive in full name")
  and "OneDrive", never "GDrive", "Drive" alone, or a name joined to ours. They say which service is meant
  and are no part of the app's name, icon or title. The guide suggests "Asya Drive" as the name of the
  user's own project.
- **No logo, no product icon, no brand colour.** Microsoft forbids its logos and icons without a licence.
  Google would allow the Drive logo on a button or beside a file, but one service with a logo and one
  without looks like a mistake, so neither has one.
- **No "Sign in with Google" button.** Google's page has rules for that button and does not say whether an
  app that asks only for access to Drive needs it. Our button reads **Sign in with browser** for both.
- **The line in About**, and in the store listings, since both companies ask for one: "Google Drive is a
  trademark of Google LLC. Microsoft and OneDrive are trademarks of the Microsoft group of companies. Asya
  Drive is not made or endorsed by either." The words follow their examples and are ours.
- **Microsoft allows its names only in the description** of an app ("truthfully state whether your app is
  compatible"), and lists the screenshots among what must be free of its brand assets. So the store's
  screenshots show the word OneDrive no more than the interface needs.

### 18.11 What the interface needs from the background service

Names are indicative. Today `BeginSignIn` takes a provider and one client ID, and no secret.

| Kind | Name | Caller | Carries |
| --- | --- | --- | --- |
| property | `Providers` | any | two entries |
| method | `ReadClientFile(fd)` | own | reads the file (at most 64 KiB, regular) and keeps a **draft** bound to the connection: `{draft?, client_id?, project?, problem?: not_desktop\|other_file\|no_secret\|not_a_client\|unreadable, details?}` |
| method | `CheckClient(client_id, secret_fd)` | own | the same for typed values, the secret through a pipe or memfd: `{draft?, id_problem?, secret_problem?}` with the values of `InvalidClientId` and `InvalidClientSecret`; an empty secret checks the ID alone |
| method | `UseClientOf(account)` | own | a draft from a saved client; the secret is not given out |
| method | `DropClient(draft)` | own | when the flow is left; also when the connection ends |
| method | `BeginSignInWithClient(provider, draft)` | own | a sign-in id |
| method | `SetClient(account, draft)` | own | the same ID: tested, then saved; another: a sign-in id. The old one stays until the new one works. Ends with `saved` or an error of §18.5 to §18.7 |
| method | `GooglePage(account?, draft?, page: new_client\|enable_api\|clients\|audience\|branding\|data_access\|new_project)` | own | the fixed address, with the project where Google takes it; the window opens it |
| signal | `SignInProgress`'s errors | own | the codes of §18.5; `GOOGLES_PAGE` as a constant of `crates/ipc`, so the window has no copy of its own |
| state | `api_not_enabled` | any | an account without its root folder yet; checked every 20 seconds while `ReportView` says the page shows |
| values | `reason: expired` with `expiry`, `client_refused` with `client_problem`; `sign_in_ends` with its `expiry`; the project's name in `AccountProblem` | any; the last own | §18.6 |
| values | `AccountStorage`: `used_in_drive`, `used_in_trash` | any | §18.8 |
| groups | `documents`, `link_deleted`, `link_in_trash`, `link_copy`, `encrypted`, `several_folders`, `overtaken`, `maybe_overtaken`, `took_along`, `left_drive`, `not_offered`, `hidden_contents`; the reasons `slash`, `empty`, `dots`, `nul`, `too_long`, `same_name` with its count; `news` for `documents`; dismissing for those with **Got it** | any, own | §18.8 |
| method | `WebPage(account, item)` | own | the address built from the checked id, Google Drive's trash without one; the window opens it |
| method | `DismissNotices(account, group, until)` | own | §10.5 |
| method | `AnswerDeletedLinks(account, items, bring_back\|trash)` | own | for one, some or all, at most 10,000 at a time; for how many it was taken |
| method | `RestoreDocuments(account, items)` | own | the same, out of Google Drive's trash |
| rule | the engine puts back what was moved or deleted here of an item in several folders, asks before it trashes a document whose link was deleted (`link_deleted`, with an answer for one, some or all), restores a document from Google's trash when asked (`link_in_trash`, for one, some or all), renames and moves it with its link, and makes an edited link again | | §18.8 |

A daemon that gives the account's kind as unknown for Google is right.

### 18.12 Decided while building the window's side (2026-12-29)

- **The choice exists only where there is one.** Until the background service offers two services,
  nothing names a second: no page of two rows, no step number, no **Back**, one name in the welcome text
  and no line about trademarks. A service this window is too old for has a row that says so and can't be
  chosen.
- **Back keeps the client.** From the page of the three tasks **Back** and Esc lead to the choice of the
  service; the client is there again on return and is dropped only when the flow is left.
- **The steps are numbered as many as there are.** Three, as the folders are chosen in the
  setup (§19.6).
- **Where the client's secret is.** In the chosen file, which the window opens and doesn't read; or in the
  field, until the field is emptied or leaves the screen. What the window makes of the field's text is a
  file in memory without a name, handed to the background service as a descriptor, and closed when the
  call has ended. No property, view, log, error or argument on the bus has it.
- **The field stays a password field when Show is used.** The text is drawn in a line under it, which a
  screen reader is not told of. So nothing of it can be copied. Once the field is empty, undo doesn't
  bring the secret back.
- **A secret in the wrong field goes nowhere.** Only what is an ID from its start to its end counts as one;
  quotation marks around it are left out. Everything else in the ID's field is not sent and not kept, and
  it is taken out of the field at once: it may be a secret of an older form, alone or beside the ID. The
  line under the field says what was wrong. The one text that stays is the start of an ID, for somebody who
  types it. A whole file pasted into either field empties both.
- **A client the background service has lost empties the fields** too, so Enter doesn't ask for a secret
  that seems to be there.
- **A single service this window doesn't know** shows the page of the choice, whose row says why nothing can
  be added; the welcome page names it as the background service does.
- **An empty field speaks up when the sign-in is wanted**, also when that was while the other text was
  still being checked. Enter waits for the check and then goes on by itself.
- **Another file that can't be used changes nothing** about the client before it; typing in the fields does
  away with one that was typed, not with one that came from a file.
- **The background service forgets clients when it restarts.** The page then says "Asya Drive doesn't have
  this client any more. Choose its file again, or enter it again."
- **What Google's page says** shows the page of §18.5 without details and without **Report a problem**, and
  with **Back to waiting**: the primary button where **Try again** was, otherwise a third one.
- **Only these of Google's addresses are opened**: the sign-in page, the pages of `GooglePage` (the one of
  connected apps too), a file or folder on Google Drive, and its trash (`WebPage`), each checked for its host
  and its path.
- **A button for all documents means those that are there now** (§18.8). The window reads the whole group, then
  asks for it. One that joins later is asked about by itself. Meanwhile the buttons of that group are busy.
- **Move all to trash…** asks "Move {n} documents to the trash on Google Drive?", "They stay there for 30 days.
  After that Google deletes them for good.", with the focus on **Cancel**. Whoever left the page before the
  number was known isn't asked. **Move document to trash** for one asks nothing: the document can be restored for
  30 days.
- **What was taken is said**, with the number the background service gives: "{n} links come back with the next
  sync.", "{n} documents go to the trash on Google Drive with the next sync.", "Asya Drive asks Google Drive to
  restore {n} documents with the next sync." For none: "Nothing was changed: these documents don't wait for an
  answer any more."
- **While changes only come from Google Drive** no button changes anything there: links can be brought back, and
  nothing goes to the trash or is restored.
- **Several buttons of a row stand under its text**, one stands beside it where there is room. They are stops for
  Tab in the current row only, as every row's.
- **Google's client ID in Settings** is cut in the middle, with the whole as a tooltip: its start and its
  end tell which it is.
- **The box for a new secret stays while Google is asked.** Refused, its line says so under the field. When
  the secret was right and only the sign-in had ended, a toast says "New secret saved" and the dialog
  becomes **Sign in to {account}**: what is left, and what **Try again** repeats, needs no client.

### 18.13 To be seen on a real account

- Everything Google's pages show: the buttons' names, where the project stands, whether the enable page
  keeps or takes the project, how a refusal looks and whether its code is readable, the warning's own words,
  whether a box for Drive appears when it is the only access asked for.
- Whether Data Access is needed (task 4 of the longer way). If not, it leaves.
- **The form of the downloaded file.** What §18.3 reads (a group `installed` or `web` with `client_id`,
  `client_secret`, `project_id`) is known from use, not from a page that was read. The first real one,
  with its values replaced, becomes a fixture. If the form is another the fields by hand still work.
- **That a link file opens the document in the browser.** It is a small `.html` page (ARCHITECTURE §5), since
  GNOME Files has no handling of its own for `.desktop` links. To be tried from GNOME Files and Dolphin,
  with Firefox and a Chromium browser.
- The Folder step, the three cards and the longer dialog at 640×480 with text at 1.5; the whole way with
  the keyboard alone and once with Orca, by someone who has not read this section.

## 19. Selective sync, completed (2026-12-29)

§8 has the page, §7.5 the step in the setup, §17.3 the milestone. They were checked against
`crates/ipc`: what they say of `ListRemoteFolders`, `FolderTreeSummary`, `Selection` and `SetSelection` is
what is there. This section adds what they left open, and holds where they differ.

### 19.1 Decisions

- **A new Apply replaces the one still in its 8 seconds** (§19.4): each carries the whole choice, so
  nothing of the first is lost, and nothing has to be applied early.
- **Closing the window inside the 8 seconds applies the choice** (§19.4): the user pressed **Apply**,
  everything removed is in the trash and in the cloud, and a choice that vanishes with the window looks
  broken. A crash, a stopped service and a sign-out still cancel.
- **Unchecking is never stopped by the safety limits**: it is the user's own choice, already shown with its
  numbers (ARCHITECTURE §6).
- **New folders sync, and the page says so** (§19.5): the one surprise of storing what is left out.
- **What can't come down stands in the tree with its reason** (§19.5), as notebooks do: it would look
  forgotten otherwise.
- **No search field**: typing jumps within the open folders (§8.6). A search over the whole drive would need
  a list of its own, and is not needed for a choice made mostly at the top.
- **A size is always the whole folder's**, also for a partly checked one: the summary has what comes.

### 19.2 The boxes

The window keeps the excluded folders as the user has them now (`Selection` and the clicks since), and the
parents of every folder it has shown.

| Box | When |
| --- | --- |
| Unchecked | the folder or one above it is excluded |
| Partly | neither is, and an excluded folder is known below it: by the window's own parents, or `partly` from the background service for what was never opened |
| Checked | otherwise |

- **Unchecking** adds the folder and takes out every one below it. For those the window doesn't know where
  they are, `ApplySelection` drops an excluded folder that is below another one; so does `Selection`'s next
  answer.
- **Checking** a folder under no excluded one, or a partly checked one, takes out all below it. Those never
  shown are not known to the window: it sends the folder in `include` (§19.7), and the background service
  takes them out.
- **Checking inside an excluded folder** takes the excluded one out and puts in the other subfolders on the
  way down (§8.2). All of them have to be known, so while a folder on the way is still loading, the box is
  busy and the change happens when it is there. If loading fails, nothing changes: "Couldn't load all the
  folders this needs, so nothing was changed. Try again."
- `partly` is about what is stored; once the user clicked that folder or one above it, the clicks count.
- The list keeps to 10,000 (§8.2). It is checked before a click takes effect.
- "Files outside folders": the check box is fixed and its row says why as tooltip and description, "Files
  that aren't in a folder always sync."

### 19.3 Large and slow trees

- An opened folder is asked for in pages of 500. Up to 5,000 it is shown when it is whole, sorted without
  regard to capitals; what takes longer than 300 ms shows "Loading…", with a count from 1,000 on
  ("Loading… 2,500 folders").
- At most four such calls run at a time, those the user opened last first. Closing a folder drops what is
  still to be asked for it. Asterisk opens at most the first 50 of the siblings.
- Only the rows in sight exist as items. A folder that was closed keeps its contents until `revision`
  moves.
- **When the tree changes** the open folders are read again, at most every 2 seconds, and replaced in one
  go: the row with the focus keeps its place on the screen (by its id), and choices stay. If it is gone, the
  focus goes to the next row, then the previous, then its parent.
- No answer within 10 seconds is §8.5's row with **Try again**; the rest of the tree stays usable.
- **A narrow tree** (2026-12-29): under a width of `flowWidth` (scaled) the caption of a row stands under
  its name, since beside it there is no room for both, and the indent per level shrinks until the names
  have `treeNameLeast`. A row is never wider than the card.
- Folders deeper than fits: beyond 8 levels the indent stops growing, and the tooltip has the whole path. So
  the name never gets narrower than about a third of the row at 640×480.

### 19.4 Applying, and the 8 seconds

1. **Apply** sends the whole choice with `undoGrace` and goes back to the account page. Apply has no
   confirmation, however much is removed: the summary said it, and Undo is there.
2. The toast: "Removing {n} folders from this computer · Undo"; with additions as well, "Removing {n} folders
   and downloading {size} · Undo". Only additions: as §8.5, at once and without Undo. Nothing is moved,
   removed or stopped before the time is over; the additions of a mixed choice wait too.
3. **Undo** takes back the whole choice: toast "Nothing was changed." without an action. Reopening the page
   shows the choice of before.
4. **Opening the page within the time** shows the waiting choice, and the toast stays above the bar. Another
   Apply replaces it, with a new toast and new 8 seconds; Undo then returns to what is stored, not to the
   first Apply. Back leaves the first one running.
5. **Another toast** with Undo applies this change, as everywhere (§4.5).
6. **The window closes properly**: it commits the change before it leaves, waiting for the answer as it does
   for a name (§15.11). When the connection just ends, the service stops or the account signs out, the
   change is cancelled, and the next page has the old choice.
7. If the change can't be kept (`failed`), the toast says "Your folder choice couldn't be saved. Nothing was
   removed." with **Choose folders** as its action.

After that there is no Undo, and none is needed: checking the folder again downloads it, or the trash has it.

**What happens to a folder that is unchecked while it holds something not uploaded yet.** The summary
says it before (§8.4). Then, in this order:

| What is in the folder | What happens |
| --- | --- |
| Files as they are on the service | to the trash on this computer |
| New files, and changes waiting to be uploaded | uploaded first, then to the trash. New changes made meanwhile too |
| The same in an account that only downloads (2026-12-29) | nothing is uploaded: they stay where they are and no longer sync. The summary says so (`two_way` of the preview) |
| A file being used by a program | it waits until it is closed (§10.6, `in_use`), then as above |
| A conflict nobody has reviewed | both copies are uploaded, and it leaves the list of conflicts with a row in the activity |
| Uploads that can't be made now: offline, signed out, paused, storage full | the whole folder waits. Folder card: "{n} folders are waiting to be removed from this computer." and why, when one reason holds: "…until you're back online.", "…until you resume.", "…until there is space on {service}." |
| Files that will never have a copy there: ignored files, names it doesn't take, refused ones | they stay with the folders they are in, under "Files that can't sync" (`only_here`) |
| Links | they stay as well, among what is good to know (`links`): there is nothing to fix about them |
| The trash can't be used | everything waits (the banner of §5.3) |

- While uploads work, one file that waits holds back only the folders it is in, not the other files: what is
  safely on the service goes first, from the bottom up.
- **Checking a waiting folder again** ends the wait. Only what already went is downloaded.
- While it waits the folder stays usable, and its row in the tree has the `caption` "Waiting to be removed",
  which is also part of the row's description.
- The activity has one row per folder that went: "Removed from this computer (in the trash)"; one that stayed
  in part: "Partly removed; {n} files stayed", which opens their group.
- **Apply is disabled** with one line above the bar while the folder itself has a problem ("Your folder has
  to be there before folders can be removed from it.") or a safety stop is open ("Answer the question about
  deleted files first." · **Review**). Paused, offline and signed out don't disable it.

### 19.5 New folders, and folders that can't come down

- The page's body gains a sentence: "New folders sync by themselves, unless they are in an unchecked one."
- An excluded folder that is renamed or moved on the service stays excluded. A folder moved **into** an
  excluded one leaves this computer as if it had been unchecked, without the toast, since it was done
  elsewhere; one moved out of it comes.
- A folder made here with the name of an unchecked one isn't uploaded (`like_unsynced`).
- When a new folder doesn't fit on the disk, "Not enough disk space" shows with **Choose folders…**.

**Rows without a check box** (§8.1's shared folders and notebooks), and what they say after the name:

| What | Caption |
| --- | --- |
| A name Linux refuses | The name has a / · rename it on {service}; or "is too long", "can't be used on Linux" |
| The same name as its neighbour | Same name as another item · rename one on {service} |
| A folder whose contents are hidden (Google, `hidden`) | You don't have access to what's in it |
| A file its owner doesn't let others download (Google, `not_offered`) | in "Files that can't sync" only, as the tree has no files: "Its owner doesn't allow downloading it. You can open it on Google Drive." |
| A shortcut to a folder (Google) | Shortcut · Asya Drive doesn't sync these |
| Too many levels down | Too deep for this computer · move it higher up on {service} |

Space says the caption to a screen reader again and changes nothing. In a folder with such rows a parent's
box counts only the others. Such a folder may be excluded already (its name was changed later): then it has
its box, so the choice can be seen, and the caption.

For a Google account the caption under the tree reads: "Only My Drive is here. "Shared with me" and shared
drives don't sync." The unlisted rest is in "Files that can't sync".

### 19.6 The same choice in the setup

- §7.5's page is this tree, with an empty choice of its own that nothing stores before **Start syncing**:
  the window sends it with `FinishSetup`. **Back** and **Changed** keep it; closing the window loses it, and
  **Continue setup** starts with everything checked.
- **No Undo and no 8 seconds**: nothing is on this computer yet to remove.
- The first line is "Downloads {size} · {free} free on this disk". **When it doesn't fit**, Start syncing is
  disabled with §8.4's error, for a folder that is new or empty. For one that holds files it is a warning and
  Start syncing works, as §7.4 has it: how much is there already isn't known.
- An unchecked folder that is in the chosen folder already: one line, "{n} of the unchecked folders are in
  this folder already. They stay as they are and aren't uploaded." The background service counts them; without
  the count the line is left out.
- **Setting up again** (§5.6): the folders that aren't on this computer start unchecked, with §5.6's line
  and under the conditions named there. How that goes is in §19.8.
- On a Google account that waits for the Google Drive API this step can't be reached (§18.5).

**Keyboard and screen reader**, beyond §8.6 and §8.7:

- Space toggles a partly checked folder to checked, then to unchecked. After a toggle the reader says the new
  state at once ("Photos, not checked") and the summary once it has stood still for 500 ms, not at every
  click.
- A row's description also has "in {parent}" from the second level on and its place, "3 of 14": Qt Quick has
  no property for a level. "Loading…" and error rows are rows of the tree and can be reached; Enter on
  "Couldn't load this folder" tries again.
- Ctrl+Enter does nothing while Apply is disabled; the reader hears why (the line above the bar).
- When the page opens the focus is on the first folder, not on the fixed first row; Up reaches that one.
- After Apply the focus is on the account page's first control, and F6 reaches the toast.
- With high contrast the dash and the check mark keep their fill, and rows without a box are told apart by
  icon and caption, not by their dimmed text alone. `muted` on `surface` passes AA (§3.1).

### 19.7 What it needs from the background service

| Kind | Name | Caller | Carries |
| --- | --- | --- | --- |
| key | `subfolders[].partly` | own | as §8.8: an excluded folder is somewhere below it |
| key | `subfolders[].leaving` | own | it is unchecked and waits to be removed |
| method | `ListRemoteOthers` (planned as the key `others` of `ListRemoteFolders`; a method, as it has its own paging) | own | §8.8's, with the kinds `name` (and which: `slash`, `too_long`, `other`), `same_name`, `hidden_contents`, `shortcut`, `too_deep` |
| method | `PreviewSelection(account, excluded, include, check_token)` | own | §8.8's, for an account without a folder too, with the check token of the one chosen; `space` (`fits`, `tight`, `too_small`) in place of `fits` and `tight`; `unuploaded` and `local_only` are absent when the folders could not be looked through in time; `two_way`, without which nothing is uploaded first; an `id` for what was shown; `present_unchecked` for §19.6 |
| method | `ApplySelection(account, excluded, include, grace)` | own | the whole choice; `include`: folders below which nothing stays excluded. It replaces a waiting one of the same account and connection. The errors `UnknownFolder`, `Busy`. The answer is a record: `result` is `applied`, `waiting` (with `change`), or why not now: `folder_problem`, `safety_stop`, `setting_up`, `drive_replaced` |
| method | `FinishSetup` | own | takes `excluded` today; no change |
| method | `PendingSelection(account)` | own | the waiting choice, for the page opened within the 8 seconds |
| members | `HoldPendingChange`, `ReleasePendingChange`, `CommitPendingChange`, `CancelPendingChange`, `PendingChangeFinished` | own | §4.5; in `crates/ipc` since 2026-12-29 |
| values | `AccountStatus`: `folders_leaving` and `leaving_waits_for: offline\|paused\|quota\|signed_out\|trash` | any | the Folder card's line |
| groups | `only_here`, `like_unsynced`; the activity's `removed_here` with the number of files that stayed | any, own | §10.6, §19.4 |

`SetSelection` stores a choice at once, with no time for Undo, so the window doesn't call it: it uses
`FinishSetup` in the setup and `ApplySelection` after it.

### 19.8 Decided while building the window's side (2026-12-29)

- **What the choice does is asked 300 ms after the last click**, and only the newest question's answer
  counts, an error too. A background service that is busy is asked again every second. Until the answer
  the line says "Working out the sizes…", and **Apply** can be pressed.
- **A folder that is newly left out always gets the 8 seconds**, whatever the answer about the choice said:
  its files may have come since. When that answer named no folder that goes, or there was none, the toast
  says "Your folder choice takes effect in a moment" with **Undo**.
- **A folder of which only a part is read keeps its dash** while something in the rest may be left out.
  Checking it waits for the rest, as a box inside an unchecked folder does. **Clear** waits for the whole top
  level too, with "Loading all your folders to clear them…" over the tree.
- **Start syncing waits until the folders were seen.** When they can't be loaded it works all the same, and
  the line over the bar says what that does: "If you start syncing now, everything in your OneDrive is
  downloaded. You can choose folders later." **Try again** stands in the tree's place. When some folders are
  left out because they aren't on this computer, the line says so.
- **A folder that is slow is the row's matter**: the row offers **Try again** after 10 seconds, long before
  the window says that the background service doesn't answer.
- **Names first, sizes when they are known.** A size nobody knows yet is "…", for a screen reader "size not
  known yet", never "0 bytes". `FolderTreeChanged` has the open folders read again when the tree's number is
  another or a size is missing. A signal that comes while a folder is being read makes another reading after
  it, since the answer may be of before; several close together make one.
- **Apply that can't say yet how a folder stands** (`Busy`): "Asya Drive is still finding out how these
  folders stand, so nothing was changed. Try again in a moment." with **Try again**. The choice stays.
- **A folder of the choice that is gone from the drive** leaves the choice, and the line says so before
  anything is applied.
- **A choice made elsewhere meanwhile** (the command line, a second window) shows at once to somebody who
  chose nothing here. Otherwise the choice here stays, with "The folders were changed somewhere else." and
  **Show them**.
- **Leaving the page with a choice that isn't applied asks**: "Discard your folder changes?" with **Keep
  editing** and **Discard**. So does anything else that leads away from it, a notification too. In the setup
  nothing asks: the way back keeps the choice.
- **The toast with Undo goes when the background service says how the change ended**, not by a clock of its
  own. While the pointer or the focus is on it the change is held. When **Undo** comes too late the toast
  says so. When nothing is heard within the longest hold and 10 seconds, it leaves and the page is read again.
- **A background service that goes away with a choice on its way or waiting**: "Asya Drive can't tell whether
  your folder choice was saved." with **Choose folders**. One not applied yet stays on the page.
- **Quit Asya Drive** makes a waiting choice first, as closing the window does.
- **Applying a choice for another account** makes the one that waits: there is one toast.
- **The page scrolls as one** when the tree has less than `treeMinRows` rows of room; the bar and the line
  about what stands in the way stay in sight.
- **Setting up again starts with the folders that aren't there unchecked** (`absent_folders`). The background
  service gives each with the ids of the folders above it, so those show the dash at once, before anything
  below them is read, and checking one brings back all that is missing in it.
  - While they can't be told, the folder is looked at again after `Changed` and with `FolderTreeChanged`.
  - What the user clicked is never overwritten. When the answer comes later than a click, a line says "Some of
    the checked folders aren't on this computer and would be downloaded." with **Uncheck them**, which
    unchecks those beside what the user left out.
  - With `absent_more`: "Asya Drive couldn't find all the folders that aren't on this computer. Those that are
    still checked are downloaded."
  - Another folder chosen on the step before has its own folders missing, or none. What only the first one did
    not have is checked again, unless the user turned it.
- **Files that stay behind in a folder** are in the activity's row with their number. It opens the page "Files
  that can't sync" with their group open and the focus on it: `stays_here`, `only_here` or `not_compared`, the
  first there is. When there is none any more, it shows the folder in the file manager.
- **An account's card in Settings has Choose folders…** too, under its path.
- **A screen reader's own cursor holds no toast**: only the keyboard focus or the pointer does, as Qt says
  nothing of the cursor. Ctrl+Z works from anywhere on the page.

## 20. Files on demand (2026-12-30)

How a file that is not downloaded yet is chosen, seen, kept and freed. The rules that protect files are
ARCHITECTURE §7; nothing here loosens them. On Linux the background service has it (written, not built yet), but for
`FilesNotOpened` and its notification (§20.7). Where this section and an earlier one differ, this
one holds. {service} and {bin} are §18.9's words.

### 20.1 Decisions

- **The two ways are called by what happens**: "Files download when you open them" and "Keep everything on this
  computer". Never "files on demand", "placeholder", "hydrate" or "mount" in the interface. A file that is not
  here is **online only**; one that is here is **on this computer**.
- **"Files download when you open them" is preselected wherever it can work.** A cloud drive is often larger than the
  free disk, OneDrive does the same on Windows, and somebody who doesn't read the question gets their files at once
  and a disk that isn't full. What it costs stands in the choice: online-only files need the internet.
- **The choice is on the Folder step, under the folder**, not a step of its own: whether it can work depends on the
  disk, and whether the drive fits depends on the choice. Setup stays three steps.
- **Where it can't work, the choice stays visible, disabled, with the reason** and what would help. Leaving it out would
  look like a fault to somebody who has it on another computer.
- **Choose folders says what appears here; this says when it downloads.** One order of three, so they can't
  contradict: not on this computer (unchecked) → shown, online only → always kept here. "Always keep" exists only inside
  checked folders.
- **An account is never switched by itself**: one set up before keeps everything until the user says otherwise.
- **Switching to downloading when opened removes nothing.** Freeing the space is a check box in the same dialog, off:
  the safe answer is the selected one, and the figure beside it shows what it brings.
- **Space is freed only when the user asks**, never by age or when the disk fills. A file that is suddenly gone
  offline is worse than a banner about space.
- **Freed copies don't go to the trash.** The trash is on the same disk and would free nothing. It is the one place where a
  copy leaves without it, so it happens only for a file {service} was just seen to have, byte for byte
  (ARCHITECTURE §7, rule 5). The page says so.
- **"Always keep on this device" and "Free up space" keep Windows' own words** on every system, as people know them from
  Explorer. Sentences around them say "this computer".
- **They live on a page of the account, "Files on this computer"** (§20.5), which takes files and folders from the
  desktop's own file chooser. So Linux has them for single files too, without a file browser of ours or a plug-in for a file
  manager. Explorer and Finder have them on a right click as well.
- **Opening a file always downloads it**, also while syncing is paused and on a metered network: the user just asked for
  it. Pause stops syncing, not using one's files.
- **A file that can't be opened is told by a notification.** The program that opened it shows only the system's own
  words, which look like a broken disk. (§20.7)
- **A long download of an opened file is told too, on Linux only**, after 10 seconds: the program looks frozen, and
  Windows and macOS show their own progress.

### 20.2 The choice in the setup

On the Folder step (§7.4), below the folder's result line and `space5` above: the label **How should files be
kept?** (`body` 600) and two choices (§20.10, ChoiceRow), one selected. The list has the role of a radio group; Up and
Down change the choice, Tab leaves it.

| Choice | Second line |
| --- | --- |
| **Files download when you open them** (preselected) | You see all your files here, and they take almost no space until you open them. Files you haven't opened need the internet. |
| **Keep everything on this computer** | Every file is downloaded now and opens without the internet. Needs {needed}. (The last sentence once the size is known.) |

- The choice shows once the first check has answered, as only that says whether the background service has files on demand.
  While another folder is looked at both can be chosen; the check may disable the first. If it was only preselected,
  the second is then selected by the window. The user's own click is kept and comes back with a folder where it works.
- **Body** of the step with the first choice: "Your {service} shows up in this folder." The sentences about both
  ways stay (§2, 2026-12-29). With the second it stays "Asya Drive keeps a copy of your {service} in this
  folder."
- **The space line** (§7.4) with the first choice: "Takes almost no space now · {free} free on this disk"
  (`muted`), whatever the size of the drive; "doesn't fit" and "tight" belong to the second choice. When the second doesn't
  fit and the first is possible, its error line ends: "Or let files download when you open them."
- **A folder that holds files** (the merge banner): one more sentence with the first choice, "Files that are in it already
  stay on this computer."
- **On a Mac** the system chooses the folder of the first choice. The field and **Choose…** give way to one line at
  the same place: "macOS keeps this folder. You find it in the sidebar of Finder." With the second choice the field is
  back, with what was in it. An account whose setup has to be confirmed again keeps what it has: "… The folder this account had goes
  into it, with everything that is in it." While that folder can't be reached the setup says so and waits; a new one is made only when
  it is certainly gone.

**When the first choice can't be had**, it is disabled, its second line is the reason (`text`, with an `info` icon), and
the second choice is selected. The code comes with the folder's check (§20.9):

| Code | Reason shown |
| --- | --- |
| `flatpak` | The Flatpak of Asya Drive can't do this: Flatpak doesn't let apps show files that aren't downloaded. The .rpm and .deb packages can. |
| `no_fuse` | Needs the package fuse3, which isn't on this computer. Install it with this command, then try again: (the command in a read-only field, **Copy**, **Try again**; without a command the first sentence and **Try again**) |
| `not_allowed` | This computer doesn't let programs show files that aren't downloaded. Its administrator can allow it. |
| `file_system` | This disk ({fs}) can't hold files that aren't downloaded. Choose a folder on another disk. |
| `not_ntfs` | Works only on a disk with the NTFS file system; this one has {fs}. Choose a folder on another disk, such as C:. |
| `windows_too_old` | Needs Windows 10, version 1709 or newer. |
| `mac_build` | This version of Asya Drive for the Mac can't do this yet. |
| `folder_in_use` (Linux, a folder that holds files) | {Programs} have files of this folder open. Close them, then try again. · **Try again** (without names: "A program has files of this folder open. Close it, then try again.") |
| anything else | This can't be used here. · **Show details** |

**Step 3** with the first choice has other words, as nothing is downloaded there: title **Choose which folders to show**,
body "Unchecked folders stay on {service} and don't appear on this computer. You can change this later." Summary
line: "Checked folders are shown · files download when you open them" (without a number: the preview of a choice doesn't count
what it shows); it never says "doesn't fit", so **Start syncing** isn't
disabled for space. The toast afterwards: "{Account} is ready. Files in {path} download when you open them." On a Mac: "… Your
files are in the sidebar of Finder and download when you open them."

Without start at login the folder is empty after every login until Asya Drive is opened. The first account turns it on
(§7.5); while it is off and an account downloads files when they are opened, the line under the switch in Settings
reads: "The folder of {account} stays empty until you open Asya Drive." (Linux; "{n} accounts" for several.) On Windows
and macOS: "Online-only files of {account} can't be opened until you open Asya Drive."

### 20.3 What it means for Choose folders

- The page's body (§8.1) for such an account: "Checked folders appear on this computer, and their files download when you
  open them. Unchecked folders stay on {service} only." §19.5's sentence follows. Sizes stay the whole folder's.
- **Checking** a folder downloads nothing. Summary: "Checked folders are shown · files download when you
  open them", as in the setup.
- **Unchecking**: files of it that are on this computer go to the trash by all rules of §8.3 and §19.4; online-only ones
  just leave, and count as neither changed nor deleted. Summary: "Removes {n} folders from this computer", more:
  "They stay on {service}. What of them is on this computer goes to the trash; empty it to get the space back." (without a
  figure: the preview gives the folders' whole size, not what is here); when
  nothing of it is here: "They stay on {service}. Nothing in them is on this computer."
- A folder that is always kept has the `caption` "Always kept on this computer" after its name; one with such files or
  folders in it "Some of it always kept". The choice itself is made on §20.5's page: two controls in one row of the tree
  would be two answers to one question.
- **Unchecking an always kept folder ends that too.** More line: "{folder} is no longer always kept." Undo takes both back.
  Checked again later, it is like any other folder.
- With "Keep everything" the page is as in §8, without these captions.

### 20.4 Changing it later

Settings › Accounts, a row after **Folders on this computer**:

| Row | Control | Second line |
| --- | --- | --- |
| Files | "Download when you open them" or "Everything on this computer", secondary **Change…** | "{here} on this computer · {online} online only"; for the second "Every file opens without the internet." |

Where it can't be had the row says "Everything on this computer", the reason of §20.2 is its second line and there is no
**Change…**. There is one place for the choice; the account page and §20.5's page lead to it with a link.

**To "download when you open them"** (dialog, `dialogWidthWide`). Title **Download files only when you open them?** Body:
"New files from {service} show up in {path} and download when you open them. Files that are on this computer now stay
here until you free up their space." Check box, off: **Free up {size} now**, description "Only files that are safely on
{service}. They then need the internet to open." (Without the figure: **Free up space now**.) Buttons **Cancel**,
**Change** (primary).

- The daemon finishes what is under way, then changes over; on Linux the folder is moved behind the scenes and is away for a
  moment. The button reads "Changing…"; closing the dialog doesn't stop it.
- Files open in programs (Linux): the dialog stays, "Close these programs first, they have files of this folder open: {programs}.
  Nothing was changed." with **Try again**.
- Toast: "Files of {account} now download when you open them".
- **On a Mac** the system keeps such files in a place of its own. Body instead: "macOS keeps these files in a folder of its own,
  which you find in the sidebar of Finder. The files in {path} move there. Those that are on this computer now stay on it until
  you free up their space." The check box is as elsewhere. Nothing has to be uploaded first: the files are moved as they are, as on
  Linux, and {path} is gone afterwards.

**To "keep everything"**. Title **Keep everything on this computer?** Body: "Asya Drive downloads all files that are
online only: {n} files, {size}. After that every file opens without the internet." Line: "{free} is free on this disk."
Buttons **Cancel**, **Download everything** (primary).

- Doesn't fit: error line "Not enough space: {size} to download, {free} free." with the link **Choose folders…**; the button is
  disabled. Tight: "Downloads {size}, which leaves only {left} free on this disk." in place of the line, below 2 GB. §8.4's other limit, a
  tenth of the disk, needs the size of the disk, which `FilesHere` doesn't give.
- Size not known yet: "Asya Drive is still listing your {service}, so the size isn't known yet." The button works, and the
  disk's reserve holds.
- Meanwhile the row reads "Downloading everything · {size} left" with **Stop** in place of **Change…**. Files open as before.
  **Stop** goes back to downloading when opened and keeps what has come: "Stopped. Files that were downloaded stay here."
- Offline, paused or signed out it waits, and the row says "Downloading everything waits until you're back online." / "…until you
  resume." / "…until you sign in."
- If a file can't come (§20.7), the change isn't finished: the row says "{n} files are still online only", and what the rest waits for,
  with **Show them** (§10.6) and **Stop** beside it, as it can still be ended. Nothing is called complete that isn't.
- A change that was taken and ends without holding is told: "Asya Drive couldn't change how files of {account} are kept. They are as
  they were." / "Downloading everything ended early. Files of {account} still download when you open them."
- An answer nobody can read is no "nothing was changed": "Asya Drive can't tell whether that worked."
- What was always kept is remembered, in case the user goes back.
- **On a Mac** the folder goes with macOS' own, so the dialog says where the files will be, before anything is changed (2026-12-30): "The
  files go to ~/OneDrive." It is proposed as at a setup: the service's name in the home folder, with " (2)" after it if that is taken,
  because that is where a user looks, and nobody has to choose. **Choose folder…** takes another folder, in which the new one is made.
  While the place is looked at, or can't be used, **Download everything** is disabled, and what stands in the way is said as at a setup;
  "This folder is on another disk. The files are moved, not copied, so choose a folder on the same disk as your home folder." If the
  name is taken by the time it is confirmed, nothing changes, the dialog names the next one and says "The files can't go there any more. Look
  at the place and try again. Nothing was changed." If it can't be used once everything is downloaded, the files go to the home folder.
  After signing out, removing the account or `before-removal` the files that are on this computer are where the folder was before macOS
  kept it, or in the home folder.

**Signing out** (§9.4): the online-only files can't stay, as nobody could download them. The dialog's body gains:
"{n} files ({size}) are online only. They leave this computer and stay on {service}. Files that are on this computer stay
in {path}." and a quiet button **Download everything first…**, which closes it and opens the dialog above. The same sentence is on
**Remove anyway**. While it isn't known how the files are kept, the dialog never says that nothing is deleted, but: "Files that are
online only leave this computer and stay on {service}. …"

**Uninstalling.** The Windows uninstaller says on its first page: "Files that are online only leave this computer and stay
in your cloud drive. To keep them here, cancel, open Asya Drive and choose Keep everything on this computer." A Linux package
can't ask, and a Mac app is dragged away; the guide says it for those. §20.7's note in the empty folder says where the files are.

### 20.5 The account page, and "Files on this computer"

**The Folder card** (§5.1), for an account whose files download when opened. Path, then:

- Its line about folders and the button **Choose folders…** stay as in §5.1.
- "{here} on this computer · {online} online only · [Manage]" (`small`, `muted`). The link's accessible name is "Manage files on
  this computer". Until it is known: "Working out what is on this computer…". Sizes are §14's: the first rounded down as
  used, the second to the nearest.

Up to date also means "everything online only is shown as it is on {service}"; the title has no second meaning.

**The page.** Top: **Back**, `caption` "{Account} · {path}", title **Files on this computer**, body "Files download when you open
them. Here you choose which ones are always here, and free up space." Then three groups, each a `heading` over a card:

1. **Space.** The figure "{here} on this computer" (`heading` 600), a bar of here against all (`accent`; accessible name
   "On this computer", value "{percent} percent of {total}"), and "{online} is online only. That saves this space on your disk." Last
   line "{free} free on this disk · [Change how files are kept]", which opens Settings at §20.4's row.
2. **Always keep on this device.** Description: "These open without the internet, and new versions download by themselves." One
   row for each: folder or file icon, name, "in {folder}", its size and state at the right ("On this computer" · "{size} left" ·
   "Waits for space" · "Waits until you're online"), and an icon button `x`, tooltip and name "Stop always keeping {name}". Below:
   secondary **Add folder…** and **Add files…**. The first 100 rows show, more with **Show more**. Empty: "Nothing yet. Add what you need without the internet, for a journey for
   example."
3. **Free up space.** Description: "Removes files from this computer that are safely on {service}. They stay visible and
   download again when you open them. They don't go to the trash." Rows:
   - "Everything that isn't always kept", second line "{size} can be freed", secondary **Free up space**. At 0: "Nothing to free
     up", disabled.
   - "Only some of it", secondary **Choose folder…** and **Choose files…**.

On Windows a last `caption`: "You can also right-click a file in Explorer and choose Always keep on this device or Free up
space." On a Mac: "You can also right-click a file in Finder."

**Choosing** uses the desktop's file chooser, opened in the account's folder, several at once. Something outside: "Choose files
inside {path}." Something that doesn't sync: "{name} doesn't sync, so it is always on this computer." Where no chooser opens, a
toast as in §7.4: "Asya Drive couldn't open your desktop's file chooser. You can use asya-drive-cli always-keep instead."

**Always keep** works at once. Toast "{name} is always kept on this computer now" ("{n} items are…"). When it doesn't fit nothing is
changed: "Not enough space: {size} to download, {free} free." A new file in an always kept folder comes by itself. Something
inside one that is kept already adds no row: "{name} is in {folder}, which is always kept already."

**Stop always keeping** takes the row away: toast "{name} is no longer always kept · Undo" (`undoGrace`). Nothing is removed; its files
stay until space is freed.

**Free up space** waits for `undoGrace` like every removal: toast "Freeing up {size} · Undo". Then:

| How it ended | Toast |
| --- | --- |
| all of it | Freed up {size} |
| a part | Freed up {size}. {n} files stayed on this computer. · **Why?** |
| nothing | Nothing was freed. {n} files stayed on this computer. · **Why?** |
| offline, signed out, or {service} doesn't answer | Nothing was freed: Asya Drive first checks that {service} has each file, and can't reach it now. |

**Why?** opens a dialog **Files that stayed on this computer**, a list with a reason each: "Open in a program" · "Changed, and
not uploaded yet" · "Always kept" · "Different from the one on {service}" · "Doesn't sync" · "{service} doesn't say whether it is
the same". Button **Close**.

Choosing something in an always kept folder frees nothing and says "{name} is in {folder}, which is always kept. Stop always
keeping it first." In Explorer both menu entries are there all the same. The limits are the same too, as a file freed in a kept folder
would only be downloaded again: nothing is freed, Explorer shows "Always keep" for it again at once, and one notification says why
(corrected 2026-12-30), for a whole folder or selection only once: "{name} is in {folder}, which is always kept. Stop always keeping
it first." For what is kept itself: "{name} is always kept on this computer. Stop always keeping it first." What has no room is told as in §20.12.
Explorer writes a word for a folder into one file after the other, so all that is said within a minute counts as one.

On Windows, deleting something that is online only reaches {service} about a minute later; until then the header reads Syncing (§7 of
ARCHITECTURE: Windows itself may have taken it away). Freeing a file that was changed in the last two minutes waits for these too.

For an account that keeps everything the page is not offered. It also shows when the service can't say: "Couldn't read what is on
this computer." with **Try again**; unknown figures are left out, never 0.

**Focus**: the page starts on its heading. After a row left, the next row's button has the focus, then **Add folder…**. The groups
are lists with one tab stop each (§10.6's keys). At 640×480 a row's size goes under its name and the buttons wrap.

### 20.6 A file that is being fetched because it was opened

- **The Transfers card** (§5.7) has it first, before the plan's: name, "{done} of {size}", second line "Opened by {program}"
  (`caption`; "Opened just now" when the program isn't known, as on a Mac), and an icon button `x`, "Stop downloading {name}". Stopping
  gives the program an error; the file stays online only and whole on {service}. No question, no toast.
- **The header** reads Syncing with the detail "Downloading {name} for {program}"; several: "Downloading {n} opened files · {size}
  left". Paused stays Paused, with "Nothing syncs until you resume. Downloading {name}, because it was opened." §5.7's calm rules hold:
  what takes under a second shows nothing.
- **Activity**: "Downloaded" as always, with "opened by {program}" in the second line. New actions: "Freed up" and "Always
  kept"; both rows show the file in its folder, as a freed one is still seen there.
- Files the plan fetches for an always kept folder are ordinary downloads.

### 20.7 Every state and error

**A file can't be opened.** The daemon fails the read with an error, at once when the reason is known, and after 60 seconds
without a byte otherwise. One notification for the account, replaced in place; it makes itself heard again at most once a minute.
From the second file on the title is "{n} files couldn't be opened" and the body has the last reason. It goes by itself when the
cause is over, at the latest after an hour. The account page has the same as a banner (warning; after "little space" in §5.3's order),
with **Dismiss**.

| Code | Title | Body | Button |
| --- | --- | --- | --- |
| `offline` | {name} needs the internet | It isn't on this computer yet. It opens when you're back online. | none |
| `no_space` | Not enough space to open {name} | It needs {size}, and {free} is free on this disk. | Free up space (opens §20.5) |
| `signed_out` | Sign in to open {name} | It isn't on this computer yet, and Asya Drive isn't signed in to {account}. | Sign in |
| `password_store` | {name} couldn't be opened | Asya Drive can't reach your password store, which it needs to download it. | Open Asya Drive |
| `throttled` | {name} couldn't be downloaded yet | {company} asked Asya Drive to wait. Try again {in a minute \| in a few minutes \| in {n} minutes \| in an hour \| in {n} hours}. | none |
| `failed` | {name} couldn't be downloaded | {service} didn't answer. The file is still there; try to open it again. | Open Asya Drive |
| `gone` | {name} is no longer on {service} | It was deleted or moved there. It leaves this folder in a moment. | none |
| `changed` | {name} was just changed on {service} | Open it again to get the new version. | none |
| `no_permission` | You can't download {name} | Its owner doesn't allow it. You can open it on {service}'s website. | none |
| `malware` | {name} wasn't downloaded | {company} says it holds malware. | none |
| `incomplete` | {name} couldn't be downloaded | What {service} sent isn't the whole file, so Asya Drive didn't keep it. Try again later. | Open Asya Drive |
| `disk` | {name} couldn't be opened | Asya Drive couldn't write to this disk. The file is still on {service}. | Open Asya Drive |

A download the user stopped is told nowhere. `{company}` is Microsoft or Google.

As built (2026-12-30):

- The wait is told as a length, not as a time of day: the background service doesn't know the user's time zone.
- Several files keep the page and the button of the last reason. A file whose name the system didn't give is not told of: a
  notification that can't say which file helps nobody.
- Never told of: thumbnails, search and backup programs, which only look, and what was refused as the folder went out of view.
- "Over" is: the service is reached again (`offline`, `throttled`, `failed`), space was freed, or the account is signed in again.
- **A folder whose files are gone** from the hidden folder beside it is told in a notification that names that place. It is the only word of where they
  were, so it comes again after a restart, until it is pressed or 30 days are over. Looking at the account's page doesn't count.
- **Asya Drive runs in another session of the same user**: the folder is shown there only, and the account says so here (`system`).
- **Something else is mounted over the folder's place**: `place_taken`. Nothing in it or under it is touched.

**A long download** (Linux): after 10 seconds, unless the account's page is in front: "Downloading {name}", "{program} opened it.
{size} left.", button **Stop**. Quiet (low urgency), never a second time for the same download, and it goes when that ends.

**Offline** (§5.2): the detail gains "Files that are online only open when you're back online."

**The account's states**, after `database` in §5.6's order. Nothing was deleted in any of them, and the detail says it:

| State | Title | Detail | Buttons |
| --- | --- | --- | --- |
| `files_unavailable`: `no_fuse` | Your files can't be shown | The package fuse3 is missing on this computer. Install it, and {path} is back. Nothing was deleted. (with the command, as §20.2) | **Try again** |
| `files_unavailable`: `not_allowed` | Your files can't be shown | This computer doesn't let Asya Drive show files that aren't downloaded. Nothing was deleted. | **Try again**; details |
| `files_unavailable`: `place_taken` | Something is in the place of your folder | {path} holds files that Asya Drive didn't put there. Move them elsewhere, then try again. Nothing was deleted. | Open folder, **Try again** |
| `files_unavailable`: `system` | Your files can't be shown | {Your system \| Windows \| macOS} reported an error. Syncing waits, and nothing was deleted. | **Try again**; details |
| `files_unavailable`: `turned_off` (macOS) | Turn on your folder in Finder | macOS asks you once before it shows a cloud folder. Open the folder and choose Enable at the top of its window. Syncing then starts by itself. Nothing was deleted. | Try again, **Open folder** |
| `moving_files` (while it changes over) | Changing how files are kept | {path} is away for a moment. Nothing is deleted. | none |

**On a Mac, what stands in the way of taking the folder in Finder away.** It goes when everything is kept on this computer, on
signing out and with `before-removal`.

- Links and special files that programs made in it do not sync, so they are nowhere else. While there are any the folder stays:
  "{n} links or special files are in this folder and nowhere else, as Asya Drive doesn't sync them. Move them out of the folder in
  Finder, and it goes on by itself." Deleting a folder with one in it is refused by Finder with: "This folder holds a link or a
  special file that only this computer has."
- Files that were changed and never came to us are kept by macOS, in a place it chooses. Notification "macOS kept files that didn't
  sync", body "Files of {account} were changed and never synced. They are in {place}. Copy what you need from there." It is shown again
  after a restart, as nothing else knows the place. When Asya Drive ended before it could note what macOS said, nobody knows whether there
  are any: "macOS may have kept files that didn't sync", body "Files of {account} that were changed and never synced may still be on this
  Mac. Look in {place} and beside it, and copy what you need from there."
- While Asya Drive is turned off in System Settings nobody can look for those links. If some were made, the folder stays and the reason
  tells the user to turn Asya Drive on; if none were, or the extension is gone altogether, it goes on.

**A folder without an account whose files can't go back yet** (on every system: after signing out, or when the account took another
folder). No page shows it any more, so after three tries a notification does, once in a run: "A folder's files can't go back to their
place yet", body "The files of {account} are in {place}. Asya Drive tries again by itself. What stands in the way: {reason}"

Icon `folder-x` on `warningTint`; `moving_files` a spinner on `accentTint`. They have §11.1's notification for a folder
problem, `moving_files` none. In the sidebar "Needs attention", "Changing…".

**Asya Drive isn't running.**

- The page **Asya Drive stopped** (§4.5) gains, when the window knows of such an account: "Until it runs again, folders whose files
  download when you open them look empty. Nothing was deleted." On Windows and macOS: "Until it runs again, online-only
  files can't be opened."
- **Linux**: the folder is then the closed place below, in which nothing can be saved. It holds one read-only text file, so
  that nobody finds it empty without a word. Name **Asya Drive isn't running.txt**:

  ```text
  Your files are not gone.

  Asya Drive shows them in this folder while it runs, and it isn't running now.
  Open Asya Drive to see them again.

  What was already downloaded is kept in this folder on this computer:
  {storage}
  Please don't change anything in it; an empty file there may be one that is online only.
  Everything else is in your {service}.

  If Asya Drive was removed, install it again and open it, and this folder is as it was.
  To have an ordinary folder instead, run "asya-drive-cli before-removal" then.
  ```

  It never syncs and is never counted as a file of the user's.
- **Quit** in Settings (§9.2): the description gains "Until then, files that are online only can't be opened." The tray and
  the command line ask nothing, as before.

**No usable trash, little space**: §5.3's banner "Only {free} is left on this disk." has **Free up space** in place of **Check
again** for such an account when at least 100 MB can be freed; `disk_full` (§5.6) has **Free up space** as its first button.

**A change to an online-only file** (writing fetches it first) that fails is one of the codes above; the program reports that it
couldn't save, and nothing of the file has changed.

### 20.8 The command line

A path is one on the drive, as in every other command. Without ACCOUNT it starts with a slash.

```text
asya-drive-cli files [ACCOUNT] [--json]
asya-drive-cli files [ACCOUNT] --when-opened | --everything [--yes] [--json]
asya-drive-cli always-keep [ACCOUNT] PATH... [--stop] [--json]
asya-drive-cli download [ACCOUNT] PATH... [--json]
asya-drive-cli free-up [ACCOUNT] PATH... | --all [--yes] [--json]
asya-drive-cli setup … [--when-opened | --everything]
asya-drive-cli always-keep [--stop] | download | free-up --from-file-manager
```

| For `--help` | |
| --- | --- |
| `files` | Show how much is on this computer and how much is online only, and what is always kept; or change how files are kept |
| `always-keep` | Always keep files or folders on this computer, or with --stop no longer. Nothing is removed by it |
| `download` | Download files or folders that are online only, once: new versions don't come by themselves |
| `free-up` | Remove files from this computer that are safely on the drive. They stay visible and download when they are opened |
| `--when-opened` | Files download when they are opened. For `setup`, what happens when neither is given and it is possible here |
| `--everything` | Download every file and keep it on this computer |

- `files` prints: "Files download when you open them." or "Everything is kept on this computer.", "{here} on this computer, {online}
  online only", "Always kept:" and a path a line, or "Nothing is always kept."
- **`setup`** says which way it will be before it asks. Without an option it takes the window's default and, where that can't be, keeps
  everything and prints the reason. `--when-opened` where it can't be is an error with §20.2's reason (status 1): a script gets what
  it asked for or nothing.
- **`files --when-opened`** frees nothing; it ends with "Nothing was removed. `asya-drive-cli free-up --all` frees up space.".
- **`files --everything`** says the number, the size and what is free, then asks "Download everything? [y/N]"; not enough space is status 1.
- **`free-up`** asks "Free up {size} in {whose drive or which library}? They stay on {service} and download when opened. [y/N]", then prints, below a line with the same, "Freed up {size}" and each
  file that stayed with §20.5's reason. Files that stayed are no failure (0); nothing freed because the drive can't be reached is 1.
  To know the size the command asks for a freeing that waits, and takes it back before the question: one that waits is made when its
  time is over, and nobody may have said yes by then. After the yes it has a freeing wait again, compares and makes it at once. When it is
  clearly more than was agreed to, more than a tenth and more than 10 MB, it is taken back and the command asks again. A freeing that
  doesn't say that it waits is never asked about: that is an error. When the drive goes away midway, what was freed is told, status 0.
- **A path that isn't taken** is named with its reason. What was wanted and holds anyway (kept with its folder) is no failure; else the
  status is 1, or 4 when there is nothing at any of the paths.
- **`--from-file-manager`** (§20.12): full paths on this computer on the standard input, each ended by a NUL byte, of any accounts.
  Nothing is asked or printed. It ends as soon as the service took them. When that can't be reached or refuses, the command shows §20.12's
  notification itself, "Asya Drive couldn't do that", and stays up to a minute for its button (GNOME takes a notification away when its
  program ends). The status is then 1 or 3; 2 stays for a command line it doesn't know, and 6 says that it failed and no notification
  could be shown: the add-on then writes to the file manager's log. The service has 25 seconds to answer. After that, and after an answer
  this version doesn't know, the title is "Asya Drive may not have done that" and the body ends with "It may still do it."
- On a Mac, where the system keeps the folder, `setup` with a FOLDER and neither option keeps everything in it and says so;
  `--when-opened` with a FOLDER is an error. `files --everything` says where the files go before it asks; `--folder FOLDER` has them in a
  new folder in that one. Elsewhere `--folder` is an error.
- `status` has one more line: "{here} on this computer, {online} online only"; when it can't be shown, §20.7's title and detail. Files that
  couldn't be opened have a line too: how many, the last one and why.
- In `--json`, `unknown` as the result says that it may have been done: the answer didn't come, or this version doesn't know it.
- Changing it asks, but for stopping a download of everything; without a terminal or `--yes`: as every other command.
- **`before-removal`** makes these folders ordinary ones before Asya Drive is removed (its arguments and statuses: ARCHITECTURE §9). It lists each
  folder with how many files are online only, says "Files that are online only leave the folder and stay on the drive. Files on this
  computer stay." and asks "Go on, and end Asya Drive?". Without such a folder it says so.

### 20.9 What it needs from the background service

Names are indicative, `crates/ipc` owns them (§4.5). Unknown figures are absent, never 0.

| Kind | Name | Caller | Carries |
| --- | --- | --- | --- |
| keys | in `CheckSyncRoot`'s answer: `when_opened` | own | `possible` or a code of §20.2; with `when_opened_command?`, `programs?`, `file_system?`; `folder_by_system` on a Mac |
| method | `FinishSetupAs(account, check_token, excluded, files)` | own | as `FinishSetup`, with `files`: `when_opened` or `everything`; a member of its own, as `FinishSetup` keeps its signature. On a Mac the token may be empty with `when_opened` |
| method | `FilesHere(account)` | any | `files`, `changing?` (`to_everything`, `to_when_opened`) with `left_bytes?`, `waits_for?`, `remaining_files?`; `possible` or the code, with its command; `here_bytes?`, `online_bytes?`, `online_files?`, `freeable_bytes?`, `free_bytes?` |
| method | `ChangeFiles(account, files, free_up)` | own | `ok`, `in_use{programs}`, `not_possible{code}`, `no_space{needed, free}`, `uploads_waiting{count}`, `failed{details}`. `when_opened` during `to_everything` is **Stop** |
| method | `PlaceForFiles(account, folder)` | own | on a Mac: where the files would go, in `folder` or, when that is empty, in the home folder; the keys of `CheckSyncRoot`'s answer, `new` with `path`, or why not. Nothing is made |
| method | `KeepEverythingIn(account, path)` | own | `ChangeFiles` to `everything`, with that place; `place_refused{place}` when it isn't free any more, and nothing changed; `Busy` once the files are on their way to another place |
| method | `ListAlwaysKept(account, after, limit)` | own | `{path, kind, bytes?, left_bytes?, waits_for?, online_only_files?}`, `more` |
| method | `SetAlwaysKept(account, paths, kept, grace)` | own | `paths` each with whether it is one on this computer (from the chooser) or on the drive; per path `ok`, `outside`, `not_synced`, `covered_by{path}`, `not_found`; for all `no_space`. With `kept` false a pending change |
| method | `FreeUpSpace(account, paths, grace)` | own | no path: all that isn't always kept. A pending change; `covered_by` refuses a path |
| method | `FreedUp(account, change)` | own | how it ended: `freed_bytes`, `stayed`, the first 500 files with their reasons, `unreachable` |
| keys | in `SyncProgress`' transfers: `fetch?`, `opened_by?` | any | the number of a fetch for an opened file, and the program's name, escaped |
| method | `StopFetch(account, fetch)` | own | |
| method | `FilesNotOpened(account)`, `DismissFilesNotOpened(account)` | own | `{count, name, code, size?, free?, retry_at?}` for the banner |
| values | `AccountState`: `files_unavailable` with a reason, `moving_files` | any | §20.7 |
| method | `BeforeRemoval()` | own | `done` (false), `folders` each with `account`, `name`, `path`, `online_only_files`, `online_only_bytes?`, `unreadable_folders`, `gone_from?` |
| method | `MakeReadyForRemoval(online_only)` | own | the same; `done` false when more files are online only than that, and then nothing changed |
| signal | `FilesHereChanged(account)` | to all | an id only; at most once a second |

A right click in Explorer or Finder, a second window and the command line change the same state, so the page reads it again at the
signal.

The types (`crates/ipc/src/types/on_demand.rs`), the members, the client, the fake for tests and the command line are written; the core
behind them is not. A service without them answers `NotSupported`. Where the types and the table differ, the types hold:

- `when_opened` is one dictionary (`result`, `command?`, `programs?`, `file_system?`, `folder_by_system?`, `details?`), the same in
  `CheckSyncRoot`, `FilesHere` and `ChangeFiles`.
- `paths` are bytes, with one word for the whole list: `local` or `drive`. At most 100,000 and 16 MiB together. An answer names only the
  paths that were refused, by their place in the list, at most 500, and how many there were.
- `DownloadNow(account, paths)` is added for §20.12: fetched once, not kept.
- `SetAlwaysKept`, `FreeUpSpace` and `DownloadNow` say where the result goes: `answer` or `notification` (a call from a file manager).
  With local paths the account may be empty: the service finds it for each path.
- `AccountStatus` has `files_unavailable` with the reason and `files_command` with the command that installs what is missing;
  `opened_by` is in `Activity` too.
- A safety stop says how many of its files are online only, and which (`online_only`).
- `ChangeFiles` has no folder and keeps its signature: on a Mac `PlaceForFiles` and `KeepEverythingIn` go beside it. `folder_by_system` in
  `FilesHere` says that they are to be used. A caller that doesn't know them gets the service's choice (§20.4), and `AccountDetails` has the
  path afterwards.
- `FreeUpSpace` with `answer` needs the account, as `FreedUp` asks for the end by account.

`crates/ipc` checks only the shape of paths. The core decides:

- A local path that is `/`, a folder above a sync folder, or anywhere else outside one is `outside`. It never means "everything below it".
- Local paths are compared name by name, never as text: `/home/ada/OneDrive2` is not in `/home/ada/OneDrive`.
- `/` with `drive` is the whole drive.
- `FinishSetupAs` with an empty token and `when_opened` is for the Mac alone; on Linux and Windows it is refused.

### 20.10 Components and object names

New icon: Lucide's `x`, for the icon buttons of §20.5 and §20.6; the others are there.

**ChoiceRow** (§12.21, new): a round mark of `checkBox` size (`control` border on `field`; selected: `accent` border and a dot of half the
size), `space3`, the title (`body` 600) over the second line (`caption`, `muted`); padding `space3`, `radiusCard`, 1 px `line`, selected
`accent` line; rows `space2` apart. The whole row is the target. Role `RadioButton`, the second line its description. Disabled: the mark
and title at `disabledOpacity`, the reason in full `text`, and the row stays reachable by keyboard so that the reason is heard.

| Where | `objectName` |
| --- | --- |
| Folder step | `filesChoice`, `filesWhenOpened`, `filesEverything`, `filesReason`, `filesCommand`, `filesRetry`, `systemFolder` |
| Folder card | `filesLine`, `manageFiles` |
| Settings › Accounts | `cardFiles`, `cardFilesLine`, `changeFiles`, `stopEverything`, `showStillOnline` |
| Dialogs | one dialog shows them all, so its parts keep their names (`dialogBody`, `dialogTrouble`, `dialogPrimary`); new: `freeUpNow`, `dialogLink` (**Choose folders…**), `downloadFirst` in the sign-out dialog |
| The page | `filesPage`, `filesHere`, `filesBar`, `filesOnline`, `filesFree`, `changeHow`, `keptList`, `kept{index}`, `stopKeeping`, `keepFolder`, `keepFiles`, `moreKept`, `freeAll`, `freeFolder`, `freeFiles`, `filesUnavailable` |
| After freeing | `stayedList`, `stayed{index}` |
| Transfers card | `openedBy`, `stopFetch` |
| Banner | `banner{index}`, as all of them |
| Account page | `stateCommand`: what to install where the files can't be shown |
| Settings › General | `loginFiles` |

### 20.11 To be seen when it is built

- **Thumbnails, search and backup programs on Linux** open files too, and a folder of pictures could download by being looked at.
  Whether Files and Dolphin make previews in such a folder has to be tried, on both. If they do, the daemon needs a rule for them
  before this is the default there; the interface has none to offer.
- Whether the file choosers of GNOME and Plasma give a path inside the folder, and read no file of it.
- What each program says for the error the daemon gives, so that the least frightening one is taken.
- macOS: the words of Finder's own menu, whether it can keep files of other apps always, and the extension itself.
- Windows: whether our words and Explorer's are the same in an English Windows, and what the system shows by itself at a failed fetch.
  If it shows our reason, §20.7's notification is left out there.

### 20.12 In the file managers on Linux

Optional add-ons for Dolphin and GNOME Files, in packages of their own (`asya-drive-dolphin`, `asya-drive-nautilus`). Everything
they do can be done in the window (§20.5) and on the command line (§20.8) too. How they are made: `file-managers/README.md`.
Written, not built or tried yet.

**Decisions**

- **Our own small add-on for each, not a menu file and not a Python script.** Dolphin's menu files can't be limited to a folder: the
  entries would stand on every file of the computer. GNOME Files' Python add-ons need one more package and run an interpreter in
  the file manager. Dolphin's interface for version control has no words for our states and has to be turned on by hand.
- **Three plain entries, no submenu**, as in Explorer: "Asya Drive ›" would cost a click on each. The words are Windows' own, so
  someone who knows OneDrive knows them.
- **An entry that would do nothing is left out**, not greyed. The one exception says why something is missing: "Always kept with its
  folder".
- **No question and no "are you sure"**: nothing is lost by any of them. Freeing space checks each file first (ARCHITECTURE §7, rule 5),
  and the file stays visible. There is no Undo here as in the window; **Download now** is the way back.
- **Success is seen in the mark** and told nowhere. Only what could not be done is told, in one notification by the background service.
- **Nothing is explained when Asya Drive isn't running**: there is no menu and no mark. The folder itself says it (§20.7).
- **The account's own folder has no entries**: keeping or freeing everything is a choice with a size and a warning (§20.4, §20.5).
  A click on the empty space in a folder has none in GNOME Files; Dolphin takes it for a click on that folder.

**The menu**, for one or several files and folders, all of them in folders whose files download when they are opened. When one of
them isn't, there is no menu.

| Entry | There when at least one |
| --- | --- |
| Download now | is online only, or is a folder with such files in it. Once: a new version doesn't come by itself |
| Always keep on this device | isn't always kept |
| Stop always keeping on this device | – in its place, when all are always kept. Nothing is removed |
| Always kept with its folder (greyed) | – in its place, when all are kept because a folder above them is |
| Free up space | is here, wholly or partly, and isn't always kept |

What doesn't sync counts for nothing, and alone it has no menu. Until it is known what a file is, all three entries show and the
background service sorts it out; they correct themselves as soon as the answer comes, normally before the menu is seen.

**The marks**

| State | Mark | In words (column) |
| --- | --- | --- |
| online only | a cloud, outlined | Online only |
| on this computer | a ring with a check | On this computer |
| always kept, and here | a filled disc with a check | Always kept |
| downloading | an arrow down | Downloading |
| a folder with both in it | none | Partly on this computer |
| doesn't sync | none | Doesn't sync |

- The shapes differ, not only the colours. Always kept but not here yet has the cloud: it would not open without the internet.
- **Dolphin**: in colour (`accent`, `success`) with a white edge, in the icon's corner, as its other marks are; also on Plasma's desktop
  and in KDE's file dialogs.
- **GNOME Files**: one colour, beside the name or the icon, as its own marks are.
- **In words**: GNOME Files has the column "Availability" in its list view, off until it is chosen; a screen reader reads it. Dolphin lets
  no add-on add a column; there the menu's entries say what a file is.

**What the notification says** when something was not done:

| Entry | Title | Body | Button |
| --- | --- | --- | --- |
| Free up space, a part | Freed up {size} | {n} files stayed on this computer. | Why? (opens §20.5's list) |
| Free up space, nothing | Nothing was freed | {n} files stayed on this computer. | Why? |
| Free up space, unreachable | Nothing was freed | Asya Drive first checks that {service} has each file, and can't reach it now. | none |
| Always keep, Download now: no room | Not enough space on this disk | {size} to download, {free} free. Nothing was changed. | Free up space (opens §20.5) |
| Always keep, Download now: offline | It downloads later | It starts when you're back online. | none |
| any other | Asya Drive couldn't do that | the reason, in §20.5's and §20.7's words | Open Asya Drive |

"Later" and "unreachable" name what it waits for: "It starts when you resume syncing." while the account is paused, "It starts when
you sign in again." while it is signed out; to say "back online" then would send the user to look for a fault in their network.
The buttons that name §20.5 open that page (`files_here` in the requested page; an older window opens the account's page). A notification that is an hour old is
taken back.

**To be seen when it is tried**: the list in `file-managers/README.md`; whether a selection of files and folders together has the menu in
Dolphin; whether the outlined cloud is clear at Dolphin's smallest mark (8 px), and whether a screen reader
says anything of a mark there.

## 21. A new version (2026-12-30)

In Settings › About, as Asya Mail has it (the owner, 2026-12-30).

### 21.1 Decisions

- **Asked only when the button is pressed.** No timer, nothing at the start, no notification, no dot, no banner. "No server of
  ours, nothing phones home" stays true to the letter.
- **Asya Drive downloads and installs nothing.** It opens the page of the version in the browser. Each package has a way to be
  updated that its system knows, and a program that replaces itself is one more thing to attack.
- **The background service asks**, as the window has no network (`network_guard`). It asks GitHub's public list for the newest
  finished release, without an account, a version number or anything of the user.
- **The window makes the address of the page itself**, from the project's fixed address and the version, after that passed §4.5's
  shape rule. No address from an answer is ever opened.
- **After three months the row says how old the version is**, counted on this computer from the date inside the program. Only here:
  a reminder elsewhere would be the notification nobody asked for.
- **Each package says how it is updated**, and what stays.

### 21.2 The row

A card right under the version lines (§9.5), one row of `settingsRowMin`: title (`body` 600), second line (`caption`, `muted`),
the buttons at the right; they go below when the card itself is narrower than `Theme.flowWidth` (scaled with the text). What happens is said in the row and announced politely. There is no
spinner: the words are enough, and nothing jumps.

| State | Title | Second line | Buttons |
| --- | --- | --- | --- |
| Before | Released on {d MMMM yyyy} | Asya Drive never looks for a newer version by itself. | **Check for a new version** |
| Looking | Asking GitHub… | It learns your internet address, and nothing about you or your files. | Cancel (`Esc`) |
| None newer (`check`, `success`) | {version} is the newest version | Checked {just now \| 2 minutes ago \| …}. | Check again |
| Offline | You're offline | Connect to the internet, then check again. | Check again |
| Failed | GitHub didn't answer | Try again in a moment, or look at the page yourself. | Open the page, Check again |
| GitHub limits the questions | GitHub asks you to wait | Too many questions came from your internet address. Try again {at {time} \| in an hour}, or look at the page yourself. | Open the page, Check again |
| Newer than the newest | This version is newer than the newest one, {newest} | It was built from the source code. | Check again |
| Nothing released yet | No version has been released yet | This one was built from the source code. | Check again |
| A newer one | see below | | **Open its page**, Check again |
| Three months old, before a check (`triangle-exclamation-point`, `warning`) | This version is {n} months old | A newer one may repair faults that matter for security. | **Check for a new version** (primary) |
| A package that doesn't know its day, before a check | Asya Drive {version} | Asya Drive never looks for a newer version by itself. | **Check for a new version** |
| Built from source, before a check | A development build | Asya Drive never looks for a newer version by itself. | Check for a new version |
| The background service is another version | The background service can't check | It is another version than this window. Log out and back in, then check again. | Open the page |

**A newer one**: the card takes `accentTint` and an `accent` icon (`arrow-up`). Title **Asya Drive {version} is out, released on
{d MMMM yyyy}**, below it the sentence of the package (`small`, `text`), then its command if it has one (read-only field, **Copy**), then the
buttons, **Open its page** primary. It stays while the window is open; nothing is remembered after that.

| Package | Its sentence | Command |
| --- | --- | --- |
| Flatpak | Download the .flatpak there into a folder of its own, and install it with this command in that folder. Your accounts and files stay as they are. | `flatpak install --user ./io.github.dogusp.AsyaDrive-*.flatpak` |
| AppImage | Quit Asya Drive in Settings, General, then put the new .AppImage in the place of the old one and open it. Your accounts and files stay as they are. | |
| `.rpm`, Fedora | Download the .rpm files for your system there into a folder of their own, and install them together with this command in that folder. Your accounts and files stay as they are. | `sudo dnf install ./asya-drive*.rpm` |
| `.rpm`, openSUSE | the same | `sudo zypper install ./asya-drive*.rpm` |
| `.deb` | the same with ".deb files" | `sudo apt install ./asya-drive*.deb` |
| `.exe` | Download the .exe there and open it. Your accounts and files stay as they are. Windows may warn you first; the guide says why. | |
| `.dmg` | Download the .dmg there and drag Asya Drive to Applications. macOS may ask again whether you trust it, and whether it may use your saved sign-in. Your accounts and files stay as they are. | |
| From source, or not known | Its page says what is new and how to install it. | |

- The window and the background service are packages of their own that fit only each other, so `.rpm` and `.deb` are installed
  together: opening one of them in a software app fails.
- When one account's files download when they are opened, one more sentence: "Close files you have open from Asya Drive first."
- After an update §9.5's line says when the service is still the old one. It is not asked then, since it would compare
  with its own version; and what was found before is forgotten.
- **Check** and **Cancel** are one button. For `keyGuard` after it changed, presses on the card's buttons do nothing, so that a
  double click doesn't cancel and a late **Cancel** doesn't ask again. `Esc` works at once.
- **Under the version** the `caption` names the package: "Installed as a Flatpak", "Installed from an .rpm package", "… from a .deb
  package", "Started from the .AppImage", "Installed with the Windows installer", "Installed from the .dmg", "A development build".
- **Open the page** without a version leads to the list of releases. When the browser can't be opened: the toast and the copying of
  §9.5's links.

**Keys and focus.** The first button has the focus after a check, except that **Check for a new version** turning into **Cancel** and back
keeps it. Enter presses it. `Esc` cancels while it is looking, and only then; otherwise it leaves Settings (§9.1). The announcement
is title and second line. Leaving the tab cancels a running check and says nothing.

**Object names**: `newVersion` (the card), `newVersionTitle`, `newVersionLine`, `newVersionCommand`, `checkVersion` (also "Check again"),
`cancelVersion`, `openVersion`.

### 21.3 The command line

`asya-drive-cli new-version [--json]`: "Ask GitHub whether there is a newer version. Nothing is downloaded." It prints the title, the
sentence, the command and the address of the page. A newer version is no failure: the status is 0 whenever GitHub answered, 1 otherwise.

### 21.4 What it needs from the background service

| Kind | Name | Caller | Carries |
| --- | --- | --- | --- |
| method | `CheckNewVersion()` | own | `result`: `newest`, `newer`, `ahead`, `none`, `offline`, `limited` (`retry_at?`), `failed` (`details`); `version` and `released_at` (unix seconds) where there is one. At most 15 seconds, one at a time; another call joins it. It is the only thing that makes this request |
| method | `CancelNewVersion()` | own | ends it; the answer is then `cancelled` |
| property | `InstallKind` | any | `flatpak`, `rpm_dnf`, `rpm_zypper`, `deb`, `appimage`, `windows`, `macos`, `source`; set when the package is built, not guessed from the path |
| property | `ReleasedAt` | any | the release's date, set at the build; absent in a development build |

- The request is `GET` on GitHub's "latest release" of the project over TLS, `User-Agent` "asya-drive" without a version (GitHub asks for
  one), no cookie, no token, an answer of at most 1 MB. Of the answer only the tag and the date are read; drafts and pre-releases
  aren't in it. "No release" (404) is `none`.
- Versions are compared by Semantic Versioning. A tag that is no version is `failed`.
- The log says that it was asked and how it ended.

## 22. SharePoint libraries (designed and written 2026-12-31, not tried yet)

For 1.1.0. How the document libraries of an organisation's sites are found, set up, shown and stopped. What Asya Drive does with
them is ARCHITECTURE §5, "SharePoint libraries"; nothing here loosens it. The owner saw and approved the layout of the sidebar, the
library's page and the page for adding one on 2026-12-31. Where this section and an earlier one differ about a library, this one
holds. What nobody has seen on a real work account is in §22.15. All names are made up. {name} is "{site} - {library}".

### 22.1 Decisions

- **A library stands below its account in the sidebar and has a page like the account's** (the owner, 2026-12-31). Who knows the
  account's page knows this one: one folder on the computer, one page, one state.
- **"Library" and "site" are the words**, as on SharePoint's own pages. Never "drive", "document library" or "tenant".
- **"Add a library" stands under each work account in the sidebar** (the owner, 2026-12-31), also while it has none: that is where the
  library will appear.
- **One field for a name and for an address, always usable.** What was typed says which it is. Two fields would ask the user to sort
  that out first.
- **The permission is asked for inside the page, not in front of it.** The way by an address needs none, so a page to be passed first
  would be a wall without a reason. Where the organisation approved it already, nobody sees a question.
- **A followed site can be added with one press**: its libraries are read beforehand, and most sites have only "Documents".
- **After Add come the folder and the folders in it**, as for an account. The second is never skipped: nobody knows how large a library is
  that others fill.
- **A deletion says "for everyone who uses this site"** wherever one is agreed to: at the setup, on the library's page and at the safety
  stop. Not at each file: a question that always comes is no longer read.
- **What concerns the sign-in is told once, at the account.** Its libraries say that they wait for it. Ten libraries must not ask ten
  times to sign in.
- **Pausing the account pauses its libraries**: "Nothing syncs until you resume" stays true, and one press stops the traffic. A library
  can also be paused alone.
- **"Stop syncing", not "Remove"**: every file on this computer stays, and "Remove from this computer" sounds like the opposite.
- **Read-only is no fault.** The library stays "Up to date"; its card says that files are only read here, and why.
- **No storage on its page.** It is the site's, and not the user's to tidy up. In its place stands who else is concerned.

**Microsoft's own client**, as people know it from its use (not looked up anew), and where we differ:

| There | Here | Why |
| --- | --- | --- |
| Folders `{organisation}\{site} - {library}` | the same | It is good, and people have it in their guides |
| Adding begins in the browser, with **Sync** on the library's page | It begins in the window; that page's address can be pasted | The button calls Microsoft's program; taking it over would break it for who has both |
| The whole library appears at once | The folder, and the folders in it, are chosen first | It may be huge, and it is other people's |
| Libraries are only in the settings | Each has a page with its state | A library that stopped has to be seen |
| A padlock on what is only read | A sentence with the reason, and what becomes of a change | A padlock says neither |
| **Stop sync** keeps the files | the same | |
| Shortcuts are folders inside the own OneDrive | They stay shortcuts, with **Sync this library…** beside them | ARCHITECTURE §5, "Not in the first version" |

### 22.2 The sidebar

```
│ [C] Contoso                       ● │
│     Up to date                      │
│    [▦] Marketing                  ● │
│        Documents                    │
│    [▦] Project X                  ! │
│        Needs attention · Documents  │
│    [+ Add a library]                │
│ [G] Google Drive                  ● │
│     Up to date                      │
│ [+ Add account]                     │
```

- **A library's row**: indented by `libraryIndent` (24), `libraryRow` (44) high; a square of `libraryIcon` (24, `radiusChip`) with the icon
  `layout-grid`, filled as an avatar (`accent` when selected); the site's name (`small` 600) over the library's name (`caption`,
  `muted`); the `statusDot`. Tooltip: "{name}" and the state.
- **The state is never told by colour alone** (§2, WCAG 1.4.1), so two things are added to the sketch:
  - The mark differs in its shape too: a disc for up to date, a ring for syncing and getting ready, two bars for paused, "!" for what needs
    attention, a hollow disc for everything that waits. All at the dot's place, 12 px at most; the accounts' rows get them as well.
  - A state that stays is written before the library's name: "Needs attention · Documents", "Paused · Documents", "Waits for {account} ·
    Documents", "Offline · …", "Setup not finished · …". The end is what is cut. Up to date, syncing and getting ready show the
    library's name alone, so the line doesn't change with every file.
- **Order**: as they were added, below their account.
- **Add a library**: under the last library, or right under the account; `libraryIndent` in, dashed like **Add account**, `small` 600. For every work or
  school account whose setup is finished. **Personal accounts and Google accounts** have none, and nothing says so: there are no sites. While its page is open, it is the
  selected row.
- **Many libraries.** The list between "ACCOUNTS" and **Settings** scrolls; the selected row is always in view. From four libraries on, the account's row has a
  chevron before its mark (`disclosureTarget`, "Hide the libraries of {account}" / "Show …"), which hides them and their button. They start
  shown, and the choice is kept in `window.toml`. Hidden, they speak through the account's second line: "1 library needs attention", with the
  mark for it, unless the account itself needs something. Hiding a selected library selects the account; a page opened from elsewhere shows
  its account's libraries. Under four there is nothing to hide, and no chevron to explain.
- **Keys.** One list and one tab stop. Up and Down walk accounts, libraries and the **Add a library** buttons. On an account or a library the
  page follows; on a button nothing happens before Enter or Space. Left goes from a library to its account and hides the libraries where that
  is possible, Right shows them or goes to the first. Ctrl+1 to Ctrl+9 count accounts only, so that they don't move when a library is added.
- **Screen reader**: "{site}, {library}, SharePoint library of {account}, {state}"; the button "Add a library to {account}"; the account's row says
  "{n} libraries", and "hidden" when they are.
- **The small window**: the sidebar is as wide as ever. While it is hidden (`F9`), the main menu (§4.6) has **Add a library** on the page of a work account
  and of its libraries, and an account's page has a line under the Folder card's others: "{n} libraries · [Show]", which shows the sidebar with the first
  library selected.

### 22.3 Adding a library

**Add a library** opens a page in the main pane: `pagePadding`, a column of at most `dialogWidthLarge`, a bottom bar with **Cancel** at its left (no
setup exists yet). No step label: like the choice of the service (§18.2) it isn't a numbered step.

- Title **Add a SharePoint library**. Body: "It becomes a folder on this computer." With several work accounts also: "With {email}."
- **Find a site**: a field with a `search` icon, placeholder "Site name, or paste its address", and an `x` ("Clear") while it holds something.
- **The list**, under a `heading`: a card with a row for each site (60 high): a `chip` with `layout-grid`, the site's name (`body` 600) over its library's name
  (`caption`, `muted`), and at the right secondary **Add**, or a tick (`success`) with "Added" (`small` 600, `text`: success green is no colour for small
  text, §2).

| Heading | When | Rows |
| --- | --- | --- |
| Shortcuts in your OneDrive | the field is empty, and a shortcut leads to a library (§22.11) | the library's site and name. They need no permission, and somebody chose them before, so they come first |
| Sites you follow | the field is empty, with the permission | the sites |
| Sites that match "{words}" | after a search | the sites |
| At this address | an address was pasted | the library or the site |

**The second line of a site** is read for the rows in sight, a few at a time, after the list is there:

| The site has | Second line | At the right |
| --- | --- | --- |
| not read yet | "Looking for its libraries…" | **Add**; pressed now, it waits for the answer with a spinner in it |
| one library | its name | **Add** |
| several | "{n} libraries" | **Choose…**, which opens them as rows below the site, each with its own **Add** or "Added". Pressed again, or Left, it closes them |
| none the user can see | "No library you can see" | nothing |
| an error | "Couldn't look for its libraries" | **Try again** |

- **Two sites of one name** in the list: the address without `https://` follows in the second line ("Documents · contoso.sharepoint.com/sites/x"). Every
  row has it as its tooltip.
- **Added** is about this account. The tooltip and the description say "In {path}". A library whose setup isn't finished has **Continue
  setup**. One that another account syncs can be added: "Documents · also synced with {account}". It is a second folder.

**What was typed.** With `://` or `.sharepoint.` in it, it is an address and is looked up at once. Everything else is words: sent
`searchDelay` (500 ms) after the last letter, from two characters on, or at once with Enter. A newer question drops the answer to the older
one. Rows shown before stay, dimmed and without their buttons, until the answer is there.

**The states of the list.** The field stays usable in all of them.

| State | What shows |
| --- | --- |
| Asking for the permission, reading the sites | "Loading your sites…" with a spinner. Shortcuts don't wait for it |
| Searching | a spinner in the field, in place of its icon |
| No followed sites | "No followed sites here. Search for one, or paste its address." Never "You have no sites" (ARCHITECTURE §5) |
| No result | **No site matches "{words}"** "Only sites that {email} can open are found. Try another word, or paste the address of the library." |
| A long list | read on as it scrolls, ending in "Loading more…"; if that fails "Couldn't load more · Try again" |
| Offline | "You're offline. Connect to the internet to find a site." · **Try again**; it goes on by itself too |
| Microsoft asks to wait | "Microsoft asked Asya Drive to slow down. Trying again in {n} seconds." |
| No answer, or none that can be read | "Microsoft didn't answer. Try again in a minute." · **Try again**, **Show details** |
| The account is signed out, or its sign-in can't be read | "Asya Drive isn't signed in to {account}." · **Show account**. The field is off |
| Without the permission | §22.4's card, in place of the followed sites and the results |

**What an address leads to**: a row, or a line under the field, linked to it as its description and announced.

| Answer | What shows |
| --- | --- |
| Looking | "Looking at this address…" |
| A library, or a folder or file in one | its row, under "At this address" |
| A site | its row, with the permission |
| A site, without the permission | "This is the address of a site. Open the library in your browser and paste the address of that page, or let Asya Drive look for sites." |
| Not SharePoint | "This isn't the address of a SharePoint site. Those begin with https:// and have sharepoint.com in them." |
| Somebody's OneDrive, or something else | "This doesn't lead to a library of a site. Asya Drive can't sync what is in somebody else's OneDrive." |
| Not allowed | "{email} can't open this. Ask somebody who runs the site to let you in." |
| Nothing found | "Asya Drive found nothing there that {email} can see. Open it in your browser, then paste the address of that page." |

The address is only read for what it names: nothing opens it, and a link made with "Share" is not accepted in the user's name. It is never
stored or logged as it was pasted. When it leads to a folder, that folder alone starts checked (§22.5).

### 22.4 The permission to look for sites

As the page opens, the background service asks Microsoft, without a window, whether the account has the permission. When it has, by the user's own yes
or an administrator's, nothing below is ever seen. Otherwise a card stands where the sites would: title (`heading`), text (`small`,
`textSoft`), buttons.

| Case | Title | Text | Buttons |
| --- | --- | --- | --- |
| not agreed to yet | Let Asya Drive look for your sites | Microsoft asks you once, in your browser. Its page says that Asya Drive can read all sites you can open; Asya Drive uses that only to list sites and find them by name. You can do without it: paste the address of a library above. | **Allow in browser** (primary) |
| an administrator has to | Your organisation has to approve looking for sites | Your files go on syncing. Send this request to your administrator, or paste the address of a library above. | Check again, **Copy a request for your administrator** |
| the organisation refuses | Your organisation doesn't allow looking for sites | Your files go on syncing. Your administrator can tell you why. You can still paste the address of a library above. | Copy details, Check again |
| an own client ID without it | This account's client ID can't look for sites | Add the permission Sites.Read.All (delegated) to it in the Microsoft Entra admin center, or paste the address of a library above. | Check again |
| the built-in one without it, or a case the window doesn't know | Looking for sites isn't possible now | Paste the address of a library above. | Check again; Show details |

- **None of these is a trouble of the account**: no banner, no mark in the sidebar, no notification.
- **Allow in browser** opens the dialog **Let Asya Drive look for sites**: the Sign in dialog of §5.2 with its Waiting state, its states of the
  keyring, **Copy sign-in address** and **Cancel**. It signs in as {email} again, with this one permission more. The sign-in of before
  stays until that worked, and also when nothing comes of it. Another account: "That's a different account", as there.
- **Afterwards**: agreed, the dialog closes, the sites load, and the focus is in the field with what was typed. "An administrator has to" and "refuses" close
  it too, and the card says so. Cancelled: the first card again, without an error.
- **The request** (toast "Request copied"): "Please approve one more permission for the app Asya Drive (client ID {id}) for our organisation:
  Sites.Read.All, delegated. With it Asya Drive shows a user the SharePoint sites that user can open anyway, and finds them by name. It can't change
  anything with it. Approve it here: {address}". The background service makes the address of fixed parts
  (`TenantId::sites_consent_address`); without one the last sentence is §7.3's.
- **Check again** asks Microsoft at once. After an administrator's approval that is enough: nobody has to sign in once more.
- The ordinary sign-in never asks for it: it would frighten people who want no library, and could need an approval they don't need.

### 22.5 The setup

**Add** makes the library at once, as "Setup not finished", as an account is after its sign-in: its folders can be listed from then on. Two pages
follow in the flow's layout (§7.1), "Step 1 of 2" and "Step 2 of 2", with **Cancel setup**, which takes the library away again (toast "Setup
cancelled"). **Back** on the first does the same and returns to the list, with what was typed. Closing the window keeps it; its page then has **Continue setup**.

**The folder** (§7.4 and §20.2: the checks, every reason, how files are kept; on a Mac the system's folder):

- Above the title, with the icon: "{name}", under it "With {email}" (`caption`). Never left out: it says whose files these are.
- Title **Where should the files of this library go?** Body: "The library shows up in this folder.", or "Asya Drive keeps a copy of the
  library in this folder.", then: "Syncing goes both ways. What you change or delete in this folder is changed or deleted for everyone who uses
  this site. What is deleted here goes to the site's recycle bin; what is deleted there goes to the trash on this computer."
- **Proposed**: `~/{organisation}/{site} - {library}`, the names cleaned and cut as in §7.4; "SharePoint" while the organisation's name isn't known; " (2)" when it is
  taken. The organisation's folder is an ordinary one, and other libraries get their place beside this one.
- **A folder that holds files**: "This folder already holds {n} files. They will be merged with the library: files that differ are both
  kept, and nothing is overwritten. What is only here is uploaded, where everyone who uses this site can see it."
- "Files download when you open them" is preselected where it can work, as for every account.

**The folders in it** (§7.5, §8, §19): the same page. Different:

- After its body: "New folders that others add sync by themselves, unless they are in an unchecked one."
- **From a shortcut or the address of a folder** only that folder starts checked: "Only {folder} is checked, because that is where you came from. Check
  more if you need them." Until the library was listed once and the folders around it are read, the line reads "Looking for {folder}…" and **Start syncing** waits,
  so that nobody gets the whole library, or what is listed later, instead of one folder. Not there: "{folder} isn't in this library any more. Choose the folders you want.", with everything unchecked. "Files
  outside folders" stays as everywhere.
- **When it can't be read whether it starts with one folder**, **Start syncing** and the boxes wait: "Asya Drive couldn't read which folder of the library to
  start with, so Start syncing waits. Try again, or press Select all or Clear and choose yourself.", with **Try again**.
- **More folders at the top than can be left out one by one** (10,000): everything stays checked, which is not what was asked for, so **Start syncing** waits until
  **Select all** is pressed; the boxes wait too: "Start syncing waits: there are more than 10,000 folders at the top, too many to leave them all out at once. Press Select all, then uncheck those you don't want."
- **Nothing starts with what nobody asked for.** Whether everything still has to be unchecked is remembered by itself, not by a message: a lost connection, a folder that can't be read, **Back** or another folder on
  this computer end neither it nor the wait. Folders that can't be read: "Asya Drive couldn't load all the folders to uncheck them, so Start syncing waits. Try again, or press Select all.", with **Try again**. The same
  after **Clear** in every setup.
- **More than 10,000 folders beside the one somebody came from:** nothing is checked: "More than 10,000 folders are beside {folder}, too many to leave them all out, so nothing is checked. Choose the folders you want."
  One that can't be chosen: "{folder} can't be synced. Choose the folders you want."
- **While it is being listed** all of it works (§8.5): "Still listing the library; more folders may appear."
- **A large one.** From 300,000 checked files and folders, together with the other libraries here, a warning line: "That is more than 300,000 files and
  folders. Microsoft advises to sync no more over all libraries, and it will be slow. Uncheck what you don't need." Nothing is unchecked by itself, and
  **Start syncing** works. When it is known only later, the page of the largest library has it as an info banner with **Choose folders**.
- Toast: "{name} is ready. Files in {path} download when you open them.", or "… Its files are downloading to {path}."

### 22.6 The library's page

The account's page (§5.1), in this order:

1. **Identity line**: "SharePoint · {organisation}" (`caption`, `muted`), the account's address as tooltip and description. "SharePoint · {email}" while the organisation's name
   isn't known, and when two accounts here are of one organisation.
2. **Status header**: the state as title. The detail begins with the library: "{name} · checked just now". When a state's detail is a sentence, the name has a line of
   its own above it. **Pause**, **Open folder**.
3. **Folder card**: the path; "{here} on this computer · {online} online only · [Manage]" (§20.5), or §5.1's line when everything is kept; **Choose folders**.
4. **In the place of Storage, a card "Shared library"**: "For everyone on this site" (`body` 600), "What you change or delete here changes for all of them." (`small`,
   `muted`), and the link **Open in the browser**. For a read-only library: §22.8. The link opens the address Microsoft gave, checked by the background
   service, and is left out without one. It opens a page, no file (§18.8 has the same).
5. **Recent activity**, with "Moved to the site's recycle bin" for a deletion.

Ctrl+O, F5, Pause and Open folder are the library's own. While files are on their way, the Transfers card takes the place of both cards as everywhere.

### 22.7 Its states

Every state of §5.2, §5.6, §5.7 and §20.7 that fits, in the words of §22.13. **What comes from the account** isn't repeated:

| State | Circle, icon | Title | Detail | Buttons |
| --- | --- | --- | --- | --- |
| the account is signed out, for any reason, or its keyring or password store is in the way | `subtle`, `clock` | Waiting for {account} | {The account's title}. After that this library goes on by itself. Nothing was deleted. | Open folder, **Show {account}** |
| the account is paused | `subtle`, `pause` | Paused | Syncing of {account} and its libraries is paused. | Open folder, **Resume {account}** |

Offline, waiting for Microsoft and metered networks read as everywhere. A OneDrive that was replaced, or is full, holds up the user's own drive alone.

**What only a library has**, in the place of `drive_not_found`:

| State | Circle, icon | Title | Detail | Buttons |
| --- | --- | --- | --- | --- |
| `403` for the library | `warningTint`, `shield-alert` | You can't open this library any more | {site} no longer lets {email} in. Ask somebody who runs the site. Your files in {path} stay as they are, and Asya Drive keeps checking. | Stop syncing…, Open folder, **Check again** |
| `404` for it | `warningTint`, `cloud-exclamation-point` | Asya Drive can't find this library | It was deleted or moved, or {email} may no longer see it; SharePoint doesn't say which. Your files in {path} stay as they are, and Asya Drive keeps checking. | Stop syncing…, Open folder, **Check again** |

- **Access lost to single files or folders** is a group "To fix", `no_access`: "{n} files you can't open any more" — "SharePoint no longer shows them to you. Your copies stay
  here and no longer sync." **Leave them here**. It is never told as a deletion.
- **A full site** (banner): "The storage of this site is full, so {n} files wait to be uploaded. They're safe on this computer, and downloads go on. Somebody who runs the site
  can free up space; its recycle bin counts too." · **Check again**
- **The first upload to a library goes alone** (ARCHITECTURE §5). Detail: "Uploading {file} first, to see whether this library takes changes"; the others are "queued".

### 22.8 Libraries that are only read here

- **When it is found out**: a news banner (info) with **Got it**, and one notification: "{name} can only be read here", "What you change in its folder stays on this computer." ·
  **Review**.
- **The card "Shared library"** then reads "Files are only read here" (`body` 600), "What you change stays on this computer." and **Why?** beside **Open in the browser**.
- **Why?** opens the dialog **Why {name} is only read here**: the reason, then "New versions from the library go on coming. To hand something in, upload it on the site." **Close**,
  **Try again**, **Open in the browser**. **Try again** is for a site whose settings were changed: the library counts as writable until the next upload says otherwise. Toast:
  "Asya Drive tries with the next change."

| Reason | Text |
| --- | --- |
| `check_out` | This library wants every file checked out before it is changed, and checked in after it. Asya Drive can't do that. |
| `required_columns` | This library wants details filled in for every file, and Asya Drive can't ask you for them. |
| `approval` | In this library somebody has to approve each change before others see it. Asya Drive can't hand in changes for that. |
| `protected` | This library protects its files for each person, so what Asya Drive gets can't be sent back. |
| anything else | SharePoint doesn't take changes from Asya Drive in this library. |

- **A file that stayed checked out.** Asya Drive checks in the upload that showed it. When that is refused, group `checked_out_there` ("To fix"): "{n} files are still checked out on
  the site" — "They were uploaded, but nobody else sees them before they are checked in. Open the library and check them in." · **Open in the browser**, **Got it**
- **What the user changes all the same** is never overwritten: group `read_only_here` ("To fix"), "{n} changes stay on this computer" — "This library can only be read here. Where the
  library has a newer version, it is beside yours. Upload yours on the site to hand it in." · **Leave them here**, **Open in the browser**. A version beside it is a conflict on §10's
  page, with **Keep both** and **Keep only this** on the library's version.
- **A file deleted here comes back**: activity "Came back · only read here", no notification.
- **Only parts that can't be changed** make no library read-only: `no_permission` (§10.6), "You can't change these files in this library. Your versions stay on this computer." A folder that
  refused is named once, not each file in it.

### 22.9 Settings, and stopping

Settings › Accounts: the libraries' cards follow their account's, `space6` in (not in the narrow layout). Header: the icon, {name}, "SharePoint · {organisation}". Rows as §9.4 and §20.4: Folder (**Open**,
**Move…**), Folders on this computer, Files, In the trash. No Name (it is the site's), Storage or Advanced. At the foot quiet **Stop syncing…**.

**Stop syncing…** (dialog, `dialogWidth`), title **Stop syncing {name}?** Body: "Asya Drive forgets this library. The files on this computer stay in {path} as ordinary files, and nothing
changes on the site." Then, when they apply:

- "{n} files ({size}) are online only. They leave this computer and stay in the library." with **Download everything first…** (§20.4);
- a warning line: "{n} changes haven't been uploaded yet. They stay in the folder but won't reach the site."

**Cancel** (focused), **Stop syncing** (secondary: nothing is deleted). Toast "{name} no longer syncs. Its files are in {path}." It asks and has no Undo, as online-only files leave at once and coming
back means a merge. The focus goes to the next card; from the library's page to the account's. Adding the library again proposes the same folder and merges.

**Signing out of the account** (§9.4) gains: "Its {n} libraries stop syncing too, and their files stay on this computer." The figures of online-only files and of changes that wait are those of all its
folders together.

### 22.10 Deleting for others: the safety stop

§6 with its limits, its question that stays and its rules. In a library:

| Part | Words |
| --- | --- |
| Paragraph, files gone here | {n} files disappeared on this computer, most of them from **{folder}**. That is {percent} of the files in this library's folder. Deleting them in the library would delete them for everyone who uses this site, so Asya Drive deleted nothing on SharePoint and is waiting for you. |
| First card (recommended) | **Bring them back**, as §6 with "from the library" · **Restore {n} files** |
| Second card | **Delete them for everyone who uses this site**, "They go to the site's recycle bin, where they can be restored for up to 93 days. Choose this only if you removed them on purpose and nobody needs them." · **Delete for everyone…** |
| Its question (dialog) | **Delete {n} files for everyone?** "Everyone who uses {site} loses them. For up to 93 days they can be brought back from the site's recycle bin." · **Cancel** (focused), **Delete for everyone** (danger) |
| Paragraph, files gone there | {n} files disappeared from the library, most of them from **{folder}**. Somebody may have deleted them, or you may no longer see them. Asya Drive deleted nothing on this computer and is waiting for you. |
| Its two cards | **Keep them and upload them again**, "Everyone who uses this site gets them back. Choose this if they were deleted by mistake." · **Upload {n} files**; **Delete them on this computer too**, as §6 · **Move to trash** |
| It looks empty | **Syncing stopped: the library suddenly looks empty**, then as §6 with "the library" |
| Notification, files gone here | Syncing stopped to keep your files safe · {n} files of {name} would be deleted for everyone who uses the site. Nothing was deleted. · Review |

- **The one dialog more** is only here: in one's own drive a wrong answer costs one's own files, here other people's. Google's **Move all to trash…** has the same (§18.8).
- When files disappeared **there**, no card is marked as recommended: in a library somebody else's deletion is an ordinary thing, and uploading 400 files again may be as wrong as removing them.
- Below the limit nothing is asked.

### 22.11 Shortcuts in the user's OneDrive

A shortcut to a folder of a library stays a shortcut. Where it is shown today, it has a way on:

| Where | Before | Now |
| --- | --- | --- |
| Choose folders (§8.1), its row without a box | Shared folder · Asya Drive doesn't sync these yet | "In a SharePoint library · **Sync this library…**"; once it is here "In a SharePoint library · it is in {path}" with **Show** |
| "Files that can't sync", `not_supported` | Asya Drive doesn't sync these yet. They stay on OneDrive as they are. | the row of the shortcut has **Sync this library…** |
| Adding a library (§22.3) | – | the first group |

- **Only when the background service has seen that the target is in a site's library.** A folder in somebody else's OneDrive keeps today's words, and so does one of which it isn't known.
- **Sync this library…** starts at the folder (§22.5), with the shortcut's folder alone checked after that. When the library is here already, it opens that library's Choose folders, at the folder: its row has the keyboard, and nothing is checked or unchecked by it.
- While its library is being added the row says "In a SharePoint library · adding it…", with a spinner in the place of the button.
- In the tree, Enter does it on such a row, and its description says so. With changes not applied, §8.5's question comes first. During the account's own setup the caption is only "In a SharePoint library
  · you can add it when this is done": one setup at a time.
- **No banner and no notification offers it.** The shortcut may be years old, and nothing is wrong.
- Removing the shortcut changes nothing at the library here, and stopping the library nothing at the shortcut.

### 22.12 Uploads over 250 MB that need a permission

This is about every work or school account, not only libraries. The group `upload_permission` (§2, 2026-12-29) always sends the user to the administrator, also when Microsoft only wants their own yes. It keeps its title,
"{n} large files need a permission", and says who can do something. "Until then …" is "Until then your changes to them are only on this computer.":

| What is in the way | Sentence | Buttons |
| --- | --- | --- |
| not agreed to (`upload_consent_missing`) | Microsoft wants your permission before Asya Drive may upload files over 250 MB. You give it once, in your browser. Until then … | **Allow in browser** |
| an administrator (`upload_admin_approval_required`) | Your organisation has to approve uploads of files over 250 MB. Send this request to your administrator. Until then … | **Copy a request for your administrator**, Try again |
| not in an own client ID (`upload_permission_not_registered`) | This account's client ID has no permission for files over 250 MB. Add MyFiles.Write (SharePoint, delegated) to it in the Microsoft Entra admin center, then try again. Until then … | **Try again** |
| not in the built-in one | Asya Drive can't upload files over 250 MB to your organisation yet. Upload them on OneDrive's website. Until then … | **Try again** |
| refused (`upload_blocked_by_policy`) | Your organisation doesn't let Asya Drive upload files over 250 MB. Your administrator can tell you why, and the details help them. Until then … | Copy details, **Try again** |
| not known which | Files over 250 MB need a permission Asya Drive doesn't have. Until then … | **Try again**; Copy details, where there are some |

- **Allow in browser** opens the dialog **Allow uploads over 250 MB**: §22.4's, for this permission. On success the files start at once; toast "Large files are being uploaded". When the answer is that an administrator has to, the
  dialog closes and the group has that row's words and button. Nobody is sent round twice.
- **The request**: "Please approve one more permission for the app Asya Drive (client ID {id}) for our organisation: MyFiles.Write of SharePoint, delegated. SharePoint wants it for uploading files over 250 MB to the user's own OneDrive.
  Approve it here: {address}".
- **In a library** neither button shows before it is known which permission opens its addresses (ARCHITECTURE §5): "Asya Drive can't upload files over 250 MB to this library yet. Upload them on the site. Until then …" · **Open in the
  browser**, Try again. Without an address of the site that can be opened, **Try again** alone. Letting somebody agree to something that then doesn't help would be worse than no button.
- It isn't asked for before a file needs it: most people never have one, and today most addresses open without.

### 22.13 The words for a library

§18.9's rule goes on: one place in the window (`Service`) and one in the background service. Two words are new, since "your OneDrive" would be wrong for what belongs to a site.

| Word | OneDrive | Google Drive | A library |
| --- | --- | --- | --- |
| {service} | OneDrive | Google Drive | SharePoint |
| {company} | Microsoft | Google | Microsoft |
| {bin} | the OneDrive recycle bin | the trash on Google Drive | the site's recycle bin |
| {storage} | OneDrive | Google storage | the storage of this site |
| {drive} (new) | your OneDrive | your Google Drive | the library |
| {its folder} (new) | your OneDrive folder | your Google Drive folder | the folder of {name} |

So: "The folder of Marketing - Documents is missing", "Listing what's in the library.", "Nothing was deleted on SharePoint." OneDrive's rules for names, its 250 GB, notebooks and "checked out" hold for a library too;
"personal account", Live Photos and "up to 30 days" don't.

- **Notifications** are §11.1's with {name} for {account}. New: no access and not found (the page's title, "{name} doesn't sync now. Nothing was deleted.", **Open Asya Drive**), and §22.8's. What comes from the account is sent once, for the
  account; with libraries its body begins "Syncing stopped for {account} and its libraries."
- **The tray's** state counts libraries; its menu keeps to the accounts' folders.
- **On the command line** a library stands wherever an ACCOUNT does, as "{site} - {library}", with `{account}/` before it when two have that name. New: `sites [ACCOUNT] [WORDS]`, `libraries [ACCOUNT] [SITE]`, `add-library [ACCOUNT] ADDRESS
  [FOLDER]`, `stop-library LIBRARY [--yes]`; `status` lists libraries below their account. For a machine without a window also `sign-in [ACCOUNT] --allow sites|uploads` (§22.4, §22.12). `add-library` says "What you delete in it is deleted for everyone who uses this site." before it asks.

### 22.14 Focus, screen readers, names

- **Adding**: the focus starts in the field, also after the permission. Down goes into the list, Up from its first row back. The list is one tab stop across its headings; Up and Down walk the rows, Tab goes on to the row's button (§10.6), and
  Enter on a row presses it. Tab: field → `x` → the permission's buttons → list → **Cancel**. Esc empties a field that holds something, then leaves the page.
- **Read out** (polite): the number once a search has rested ("4 sites", "No site matches …"), the line of an address, the permission's title and text when they change. Not every letter, and not second lines that arrive later.
- A row's name is the site's; its description the library, the address, and "Added, in {path}". The button's name is "Add {name}", "Choose a library of {site}".
- **In the setup** the folder field and **Start syncing** have the sentence with "for everyone who uses this site" in their description.
- **The safety stop's dialog** opens on **Cancel**; Enter doesn't delete before the other button has the focus, and no button takes a press for `keyGuard`.
- **After a library was added** the focus is on its page's first control, and its row is selected.
- **Names from SharePoint** are text from outside: escaped, isolated, elided at the end with a tooltip (§14). Neither they nor addresses reach a log.
- At 640×480 the page scrolls as a whole, the bar stays; **Add** goes under the text when a row is narrower than `flowWidth` scaled by the text.

New icons (Lucide): `layout-grid`, `search`. New in `Theme`: `searchDelay`, `libraryIndent`, `libraryIcon`, `libraryRow`, `siteRow` (60).

| Where | `objectName` |
| --- | --- |
| Sidebar, menu | `library{index}`, `addLibrary{index}`, `toggleLibraries{index}`, `menuAddLibrary`, `librariesLine` |
| Adding | `librarySearch`, `librarySearchClear`, `libraryAddressLine`, `siteList`, `site{index}`, `siteAdd{index}`, `siteChoose{index}`, `siteLibrary{index}`, `sitesRetry` |
| Permission | `sitesPermission`, `sitesAllow`, `sitesRequest`, `sitesCheckAgain`, `sitesDetails` |
| Library page | `sharedCard`, `openSite`, `whyReadOnly`, `showAccount`, `resumeAccount` |
| Settings | `cardLibrary{index}`, `stopLibrary` |
| Tree, groups, stop | `syncThisLibrary`, `allowUploads`, `requestUploads`, `deleteForEveryone` |

### 22.15 What it needs from the background service, and what is open

The names as they are built (2026-12-31); the signatures are in `crates/ipc/src/lib.rs`, the reasons in ARCHITECTURE §4. **A library has an id like an account's, and
every member that takes `account` takes it**: status, progress, activity, folders, conflicts, issues, stops, files, pause. Those about the sign-in and the storage refuse it
(`InvalidArgument`). `ListAccounts` stays as it is, so that nothing takes a library for an account.

| Kind | Name | Caller | Carries |
| --- | --- | --- | --- |
| method | `ListLibraries()` | any | `[{id, account, site?, library, state, setup_finished, read_only}]`, in the order they were added; `AccountsChanged` says that this list or the accounts' changed |
| method | `LibraryDetails(library)` | own | `address?` (checked), `organisation?`, `writing` (why it is read-only, or `possible`, `not_known`), `starts_with?`: the folder that alone starts checked. The number of items is `FolderTreeSummary`'s |
| method | `SitesAccess(account, again)` | own | `access`: `granted`, `consent_missing`, `admin_approval`, `not_registered`, `blocked`, `personal`; `own_client`, `consent_address?`, `details?`. `again` forgets the refusal it remembers |
| method | `BeginPermission(account, sites \| uploads)` | own | a sign-in id, then `SignInProgress` as ever. The stored sign-in is replaced only by one of the same account |
| method | `FindSites(account, words, next)` | own | empty words: the followed ones. `[{id, name, address?}]`, `next?`. A new question ends the one before |
| method | `SiteLibraries(account, site, next)` | own | `[{drive, name, address?, added?: {library, path?}, also_with?}]`, `next?` |
| method | `LookAtAddress(account, address)` | own | `leads_to`: `library` with `library`, `site_name?` and `folder?`; `site` with `site`; `site_needs_permission`, `not_sharepoint`, `something_else`, `no_access`, `nothing` |
| method | `LibraryShortcuts(account)` | own | `[{item, name, library, site?, folder}]`, only those whose target was seen to be in a library; `library` as in `SiteLibraries`, so it says what is added |
| method | `AddLibrary(account, drive, folder, folder_name)` | own | `result`: `added` or `already_added` with `library`, its id; `no_access`, `nothing` |
| methods | `ProposedSyncRoot`, `CheckSyncRoot`, `FinishSetupAs` with a library's id | own | as they are; the proposal is §22.5's |
| method | `StopLibrary(library)` | own | nothing, or an error; also ends an unfinished setup. It removes the record and the database, and no file but our own unfinished downloads and what is online only |
| method | `CancelLibrary(library)` | own | `true`: the setup wasn't finished, and the library ended as with `StopLibrary`. `false`: it is set up by now, and stays |
| method | `TryWritingAgain(library)` | own | §22.8 |
| method | `DismissReadOnly(library)` | own | **Got it** on the news of §22.8, which `LibraryDetails`' `read_only_news` says |
| keys | `AccountStatus` | any | `waits_for_account`, `paused_with_account`, and `out_of_reach` (`no_access`, `not_found`) beside the state `waiting` with `drive_not_found` |
| key | `AccountProblem` | own | `uploads`: for the group `upload_permission`, the same as `SitesAccess` says of sites. |
| groups | `no_access`, `read_only_here`, `checked_out_there` | any, own | §22.7, §22.8 |

- **`trouble`** is in the answer of every question to Microsoft, in the place of what was asked for: `reason` (`permission`, `not_signed_in`, `offline`, `throttled`, `no_answer`,
  `replaced`), `permission?` (as `SitesAccess`), `retry_at?`, `details?`. These are §22.3's states of the list.
- **A safety stop** says nothing more than an account's: every one of a library is for everyone, and `retention_days` is 93.
- **A shortcut in the folders** (`ListRemoteOthers`) is one that leads to a library when `LibraryShortcuts` has its `item`: the folders come from the computer, without
  asking anybody, and that has to be asked for.

`Pause` of an account holds its libraries without changing what each was set to: one that was paused alone is still paused after the account goes on.

**The window's part** (written 2026-12-31, not built): everything of §22.2 to §22.12 that is the window's, and connected to the
calls above. With a background service that doesn't know them nothing of libraries shows. Decided while writing:

- **The list of sites is one card**, with its headings as bands in it, as the lists of a safety stop and of the folders have them. A card for each heading would need a page that
  scrolls inside another more than once.
- **A click on a row only goes to it.** What puts a folder on the computer is the button, or Enter on the row.
- **A site's row says "Added" and has no button** once its only library is here; one with several keeps **Choose…**.
- **What a failure says.** Adding: toast "Couldn't add this library." and the reason in §22.3's words. Stopping: the dialog stays, **Couldn't stop syncing {name}**, "Nothing was changed: something on
  this computer failed. Try again; if it happens again, copy the details and report the problem." Cancelling the setup: toast "Asya Drive couldn't cancel the setup. Try again."
- **Try again** in "Why {name} is only read here" (§22.8) closes it with the toast "Asya Drive tries with the next change.": whether it works is only known when something is sent.
- **Once a library is added, its setup opens only while the page that asked for it still shows**, for the same account, with no dialog over it and
  no folders changed on it. Who went somewhere else stays there; the library is in the sidebar with **Continue setup**. An **Add** that still waited for the libraries of its site is forgotten once a setup opens.
- **"Delete {n} files for everyone?" closes with its stop.** When that stop has ended, was answered, was replaced or can't be read, the question goes: "The question was out of date, so it was closed. It deleted
  nothing." A dialog is never there without its words, as the window behind it takes nothing.
- **What isn't known of online-only files is said.** While their number is unknown or old, **Stop syncing** and **Sign out** say "Files that are online only leave this computer and stay in the library."
- **Hiding the libraries of an account** while one of them shows goes to the account; a library that is opened is never a hidden one.
- **Two accounts with libraries**: a library's page has the organisation only when it is known to differ from the other account's, else the account's address.
- **A library whose setup was finished from somewhere else** is not taken away by **Cancel setup**: "{name} is set up already, so it stays."
- **While the folder to start with is looked for** (§22.5) the boxes take no click; **Select all** and **Clear** end the search. Until it is known whether there is such a folder all of them wait.
- **How many files are checked** for the 300,000 is counted from the folders as they are listed, and shows as soon as each at the top knows what it holds. With two banners on the page already the advice isn't there.
- **Several cards in Settings have the same buttons**, so a screen reader hears the library's name with each.
- **The card for the permission has at most two buttons**; what Microsoft said is behind **Show details** only where no words of ours say what it is.

**Open:**

- **To be seen live**, with ARCHITECTURE's list: the words of Microsoft's page for `Sites.Read.All`, which §22.4's card has to match; whether an address from the browser's bar is always understood; how often the followed sites are empty though
  they shouldn't be; whether reading the libraries of the sites in sight is slowed down by Microsoft. If it is, they are read when **Add** is pressed.
- **The provider's part for uploads** is written (2026-12-31): a sign-in that asks for `MyFiles.Write` and an address for its approval (ARCHITECTURE §5). To be seen live: whether Microsoft takes SharePoint's permission in the same sign-in as Graph's. It is asked for in the browser alone.
- **A guest in another organisation** needs a sign-in there. Such an address ends in "found nothing" or "can't open this"; whether more can be said is to be seen.
- **How `approval` and `protected` are recognised.** Until they are, those two reasons never show.
