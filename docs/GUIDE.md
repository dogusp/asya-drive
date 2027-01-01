# Asya Drive: user guide

How to use Asya Drive, from the first sign-in to the day something goes wrong. [README](../README.md) says what it is.

> **This is a first release.** With real accounts, OneDrive has been tried on Linux, Windows and macOS, and Google Drive on Linux. Keep a
> copy of what you can't lose, as with any program that syncs.

## Contents

- [Installing](#installing)
- [Adding an account](#adding-an-account): [OneDrive](#onedrive), [Google Drive](#google-drive), [removing one](#removing-an-account)
- [SharePoint libraries](#sharepoint-libraries)
- [The folder](#the-folder)
- [Files that download when you open them](#files-that-download-when-you-open-them)
- [The window](#the-window)
- [What happens to a file](#what-happens-to-a-file)
- [Choosing folders](#choosing-folders)
- [Files that changed in two places](#files-that-changed-in-two-places)
- [When syncing stops and asks](#when-syncing-stops-and-asks)
- [Files that can't sync](#files-that-cant-sync)
- [Files with the same name on Google Drive](#files-with-the-same-name-on-google-drive)
- [Google's documents](#googles-documents)
- [Settings](#settings)
- [Keyboard shortcuts](#keyboard-shortcuts)
- [Without a desktop](#without-a-desktop)
- [Privacy](#privacy)
- [When something fails](#when-something-fails)
- [What Asya Drive does not do](#what-asya-drive-does-not-do)

## Installing

The packages are on the page of the [latest release](https://github.com/dogusp/asya-drive/releases/latest);
[README](../README.md#installing) says which one is for your computer, and [packaging](../packaging/README.md) how to build one yourself.

Every file of a release has its SHA-256 in `SHA256SUMS` beside it. Asya Drive has no paid certificate, so Windows and macOS warn you once for
each version you download.

### On Windows

Windows 10 (version 1809) or newer, 64-bit. Open the `.exe`. It installs for you alone and needs no administrator.

- **"Windows protected your PC"** appears because Windows doesn't know who made the file. Choose **More info**, then **Run anyway**. To be sure the file is ours,
  compare what `Get-FileHash .\asya-drive-*.exe` prints in PowerShell with `SHA256SUMS`.
- **Updating:** open the newer `.exe`. A running Asya Drive is closed and started again; accounts, settings and files stay as they are. Close files you
  have open from Asya Drive first. An older version can't go over a newer one.
  If the computer went off during the update and Asya Drive doesn't start, open the `.exe` again: it puts everything right.
- **The command line** is `asya-drive-cli.exe` in `%LOCALAPPDATA%\Programs\Asya Drive`. In PowerShell:
  `& "$env:LOCALAPPDATA\Programs\Asya Drive\asya-drive-cli.exe" status`
- **Removing:** Settings › Apps › Installed apps › Asya Drive › Uninstall. Files that are on this computer stay in their folders. Files that are online only
  leave it and stay in your cloud drive; you are told how many before anything happens. To keep them here, cancel, open Asya Drive and choose **Keep everything on
  this computer**. Your accounts, and whether Asya Drive starts at login, stay for the next time, unless you say that they go too.
  If Windows can't find the uninstaller, an update was cut off: open the `.exe` again first, then uninstall.

### On macOS

macOS 14.4 or newer. Open the `.dmg` and drag Asya Drive onto Applications. Start it from there, not from the image: only from there can it start
when you log in.

- **"Apple could not verify…"** appears at the first start. Choose **Done**, not Move to Trash. Then open System Settings › Privacy & Security, scroll down to
  "Asya Drive was blocked" and choose **Open Anyway**. To be sure the file is ours, compare what
  `shasum -a 256 ~/Downloads/asya-drive-*.dmg` prints in Terminal with `SHA256SUMS`.
- **Updating:** quit Asya Drive first (Settings › General), then drag the new one onto Applications and choose **Replace**. macOS asks once
  whether the new version may use your saved sign-in: choose **Always Allow**. Accounts, settings and files stay as they are.
- **The command line:** `"/Applications/Asya Drive.app/Contents/MacOS/asya-drive-cli" status`
- **Removing:** turn off **Start at login** in Settings › General. Then run this in Terminal, which ends Asya Drive and makes its folders ordinary ones, and
  tells you first if files are online only:

  ```bash
  "/Applications/Asya Drive.app/Contents/MacOS/asya-drive-cli" before-removal
  ```

  Then drag Asya Drive from Applications to the Trash. Your files stay. If you forgot to turn off starting at login, delete
  `~/Library/LaunchAgents/io.github.dogusp.AsyaDrive.daemon.plist`. Your accounts stay in `~/Library/Application Support/Asya Drive`, and the
  sign-ins in Keychain Access under `io.github.dogusp.AsyaDrive.RefreshToken`; delete both if you don't want them back.

### On Linux

Asya Drive keeps your sign-in in a keyring that offers the Secret Service, such as GNOME Keyring, KWallet or KeePassXC. GNOME and
KDE Plasma bring one. Without a keyring no account can be added, and Asya Drive says so.

**The `.rpm` and `.deb` files** belong together: download those for your system into a folder of their own and install them there with
`sudo dnf install ./asya-drive*.rpm`, `sudo zypper install ./asya-drive*.rpm` or `sudo apt install ./asya-drive*.deb`. A newer version is
installed in the same way over the old one.

Before you remove them, run `asya-drive-cli before-removal`: it makes folders with online-only files ordinary ones, and says first how
many there are. Without the command line, choose **Keep everything on this computer** in the window. Each user of the computer does this for
their own folders; the packages can't do it for them. Your accounts and settings stay for the next time, **Start at login** too.

**If you removed them without that,** nothing is lost. A folder whose files download when you open them now holds only a text,
"Asya Drive isn't running.txt". What was on this computer is in a hidden folder beside it: for `~/OneDrive` that is
`~/.OneDrive (Asya Drive)`, and the text has the exact name. The rest is in your cloud drive.

- **To have it all back,** install Asya Drive again and open it: the folder is as it was. If it is to go for good, run
  `asya-drive-cli before-removal` now and remove the packages after it.
- **Without installing it again,** copy what you need out of the hidden folder (`Ctrl+H` shows it in most file managers). An empty file in there is
  usually one that was online only; get it from the drive's web page. Copy rather than move, so that Asya Drive finds everything if you do install
  it again.

#### The AppImage

One file for most other distributions of 2022 and later, 64-bit. Nothing is installed.

- **Starting it:** put it where it can stay, for example `~/Applications`. Allow it to run, in your file manager's properties of the file or with
  `chmod +x Asya-Drive-*.AppImage`, and open it.
- **If it doesn't open** and a terminal says something about FUSE, install your distribution's package `fuse3`. Files that download when you open
  them need it too. Without FUSE, run `./Asya-Drive-*.AppImage --appimage-extract` once, and from then on start `AppRun` in the folder
  `squashfs-root`, which has to stay there.
- **You may move or rename the file.** Open it once afterwards, so that Asya Drive starts at login from the new place.
- **The command line** is in the same file: `./Asya-Drive-*.AppImage cli status`.
- **Updating:** quit Asya Drive (Settings › General), put the new file in the place of the old one and open it. Tools such as AppImageUpdate can do it
  with a small download; Asya Drive never updates itself.
- **Removing:** turn **Start at login** off and quit (both in Settings › General), then delete the file. If files download when you open them, run
  `./Asya-Drive-*.AppImage cli before-removal` in place of quitting: it makes your folders ordinary ones and quits.
- **One Asya Drive at a time:** where a package or the Flatpak is installed, that one's background service is used, and the AppImage doesn't accept it.
  Remove the AppImage in this way before you install one of them. Quitting matters: until then your session still knows the file.

#### The Flatpak

For every distribution with Flatpak. It has everything but files that download when you open them.

- **Installing and updating:** `flatpak install --user ./io.github.dogusp.AsyaDrive-*.flatpak` in the folder with the file. It isn't on Flathub, so
  `flatpak update` finds nothing new.
- **The command line:** `flatpak run --command=asya-drive-cli io.github.dogusp.AsyaDrive status`.
- **Removing:** `flatpak uninstall --user io.github.dogusp.AsyaDrive`. Your files stay in their folders.

## Adding an account

![The first start](pictures/first-start-light.png)

Press **Add account** in the sidebar, or `Ctrl+N`, and choose the service. It takes three steps: sign in, choose the folder on this computer,
choose what to keep in it. If you stop halfway, the account waits in the sidebar as "Setup not finished".

### OneDrive

Press **Sign in with browser**. Microsoft's own page opens; you sign in there, and Asya Drive never sees your password. Personal, work and
school accounts all work.

Some organisations let their members use only programs the administrator has approved. Asya Drive says so when it meets that, and offers an
address to send to the administrator.

### Google Drive

Google lets a program like this offer its sign-in to everybody only after a yearly check that costs money. Asya Drive is free, so here you make the
**client** yourself, once: an ID and a secret by which Google knows the program. The window leads you through it, with a button for each of Google's
pages:

1. **Make a client.** Open Google's page with the account whose Drive you want. Choose the application type **Desktop app**, accept the terms and
   continue. Google then shows "OAuth client created".
2. **Give it to Asya Drive.** Download the file Google offers there and choose it in the window, or copy the client ID and the client secret. Google
   shows the secret only this once.
3. **Switch on the Google Drive API** for the same project, with the button in the window.
4. **Sign in.** On Google's page, tick the box for Google Drive.

Delete the downloaded file afterwards: whoever has it has your secret. Asya Drive keeps its own copy in your keyring.

A client made this way works only for the account that made it. For several accounts, or an organisation, the window shows
**For several accounts or an organisation**: an ordinary Google project, which takes a few more steps. As long as such a project is "In testing",
Google ends every sign-in after 7 days, so publish it as the window describes.

### Removing an account

**Settings** > **Accounts** > the account > **Sign out**. Your files stay on this computer and on the drive; nothing is deleted. The sign-in
is deleted from your keyring. Changes that were not uploaded yet stay in the folder but don't reach the drive any more; you are told how many there are.

## SharePoint libraries

With a work or school account Asya Drive also syncs the document libraries of the SharePoint sites you can open. Each library is a folder of its own, in a
folder with the name of your organisation, such as `~/Contoso/Marketing - Documents`, and it has its own page below its account in the sidebar.

![A library below its account, up to date](pictures/library-light.png)

> **A library belongs to everyone who uses its site.** What you change or delete in its folder is changed or deleted for all of them. What you delete goes to
> the site's recycle bin.

### Adding a library

![The sites you follow, with the libraries that can be added](pictures/add-library-light.png)

Press **Add a library** below the account in the sidebar. There are two ways to find one:

- **By its name.** The page shows the sites you follow, and finds others when you type. Microsoft asks you once, in your browser, to allow that; some
  organisations want an administrator to approve it, and the window has the request to send.
- **By its address.** Open the library in your browser, copy the address of the page and paste it into the same field. This needs no permission. The address of a
  folder works too: then only that folder is checked at first.

Press **Add**, choose the folder on this computer, then which folders of the library you want. Libraries can be very large, so look at that list before you
press **Start syncing**.

When your OneDrive has a shortcut to a library, the page shows it first. The shortcut itself stays as it is.

### Libraries that can only be read

Some libraries take no changes from a program like this: they want every file checked out before a change, details filled in, or an approval. Asya Drive
finds out with the first file you change, and uploads that one alone. From then on the library's page says "Files are only read here"; **Why?** gives the reason.

New versions go on coming. What you change stays on this computer and is never overwritten, and a file you delete comes back.

### When you lose access

When a site no longer lets you in, syncing of its library stops and the files on this computer stay. SharePoint doesn't always say whether something was
deleted or is only hidden from you, so what somebody deleted there leaves this computer only after at least
six hours, and Asya Drive asks when many files are gone.

### Stopping

**Settings** > **Accounts** > the library > **Stop syncing…**. The files stay in the folder as ordinary files, except those that are online only: they leave this
computer and stay in the library. Nothing changes on the site. Signing out of the account stops its libraries too.

## The folder

Asya Drive proposes a folder in your home folder, such as `~/OneDrive`. Any other one will do, as long as it is on a disk of this computer.

If there are files in it already, they are merged with the drive: what is only here is uploaded, what is only there is downloaded, and a file that
differs is kept in both versions. Nothing is overwritten.

Syncing goes **both ways**. What you change or delete in the folder is changed or deleted on the drive too, and the other way round.

## Files that download when you open them

At the end of the setup you choose how files are kept:

| Choice | What it means |
| --- | --- |
| **Files download when you open them** | All your files are in the folder, but take almost no space until you open them. One you haven't opened needs the internet. |
| **Keep everything on this computer** | Every file is downloaded and opens without the internet. |

The first one is selected where it can work. An account you set up before changes only when you say so: **Settings** > **Accounts** > **Files** > **Change…**.

A file that is not here is **online only**. Looking at a folder, its previews or a search downloads nothing; opening a file does. When one can't be
opened, a notification says why.

**Manage** on the account's page opens **Files on this computer**:

![How much is on this computer, and what is always kept there](pictures/files-here-light.png)

- **Always keep on this device** is for what you need without the internet. New versions of it download by themselves.
- **Free up space** removes the copies here that are safely on the drive. They stay visible, download again when you open them, and don't go to the
  trash. Asya Drive never does this by itself.

Explorer on Windows and Finder on a Mac have such choices on a right click too. For Dolphin and GNOME Files there are add-ons in packages of their own.

- **On Linux** it needs the .rpm, the .deb or the AppImage; the Flatpak can't do it. While Asya Drive is stopped, the folder is empty but for a note that says so.
- **On a Mac** macOS chooses the folder. You find it in the sidebar of Finder. The first time, open it there and choose
  **Enable** at the top of the window: until then macOS shows nothing in it. Asya Drive notices it by itself.

Before you remove Asya Drive, read what [Installing](#installing) says about removing it: files that are online only leave the computer then, and stay on
the drive.

## The window

![An account that is up to date](pictures/main-window-light.png)

Your accounts are on the left, each with its state. On the right is the one you chose: its folder, how full the drive is, and what changed last.
Closing the window doesn't stop anything: syncing goes on in the background. **Settings** > **General** > **Quit** stops it.

| State | What it means |
| --- | --- |
| Up to date | The folder and the drive are the same. |
| Syncing | Files are on their way. |
| Paused | You pressed **Pause**. It stays so until you press **Resume**, also after a restart. |
| Setup not finished | You signed in, but chose no folder yet. |
| Sign in to keep syncing | The sign-in has ended, as after a changed password. Your files are where they were. |
| Waiting for your keyring | The keyring is locked. **Unlock** shows its window. |
| Your OneDrive is full | Downloads go on; uploads wait until there is space. |

`F5` looks for changes at once. You don't need it: changes are noticed by themselves.

## What happens to a file

| You do this | Asya Drive does this |
| --- | --- |
| Add or change a file here | uploads it |
| Add or change it on the drive | downloads it, and puts it in place only when it is whole |
| Move or rename it | moves or renames it on the other side; it isn't sent again |
| Delete it here | moves it to the recycle bin of OneDrive, or the trash of Google Drive |
| Delete it on the drive | moves it to the trash of this computer |

So a deletion can be taken back, for as long as that trash is not emptied. Both services empty theirs by themselves after some time.

## Choosing folders

![The folders of a drive with check boxes](pictures/choose-folders-light.png)

**Choose folders** on an account's page shows the folders of the drive with their sizes. Checked ones are kept on this computer. Uncheck one, and
the page says how much goes; press **Apply** (`Ctrl+Enter`). You then have a few seconds to press **Undo**.

A folder you leave out **stays on the drive**. Its copy here goes to the trash of this computer, so the space is free only when you have emptied that. What you
changed in it is uploaded first, and files the drive doesn't take stay where they are.

New folders are kept, unless they are made inside one you left out.

## Files that changed in two places

![A file in two versions, side by side](pictures/conflicts-light.png)

When a file was changed here and on the drive at the same time, Asya Drive keeps both: the drive's version under the file's name, this computer's as a
copy beside it, with "conflict", the name of the computer and the date. Nothing is lost, and there is no hurry.

**Conflicts** on the account's page lists them. Look at both with **Show in folder**, then

- **Keep both** takes the file off the list and touches nothing.
- **Keep only this** moves the other version to the trash. If one of them changed since you looked, nothing is done.

## When syncing stops and asks

![Syncing has stopped, with the answers there are](pictures/safety-stop-light.png)

When one sync would delete very much at once, Asya Drive does nothing and asks. It stops at more than 500 files, or more than 30 % of what an account syncs.
You see which files they are, on which side they are gone, and what you can do:

- **Bring them back** restores them where they disappeared.
- **Delete them** goes on: they go to the trash or recycle bin of the other side.

It also stops when the folder is missing, as when a disk is not connected, when another folder is in its place, or when the drive is suddenly
empty. This protection can't be turned off.

## Files that can't sync

A file that can't sync stays where it is, and the others go on. The account's page says how many there are; the list says why, and what to do:

- **The name doesn't fit.** OneDrive takes no names with `" * : < > ? |`, among others, and Linux none with `/`. Rename the file on the side the list names.
- **Two folders on Google Drive have the same name.** Neither comes until you rename one of them there. Files are no problem, see below.
- **It is open in another program.** It syncs once it is saved and closed.
- **The drive is full, or this disk is.** It waits for space.
- **It is over 250 MB and your organisation wants a permission for that.** The list says whether you can give it yourself or an administrator has to.
- **It is a link, a socket or another special file.** Asya Drive doesn't follow links.
- **You may not change it.** Somebody shared it with you for reading only. Your version stays here.

## Files with the same name on Google Drive

A folder on Google Drive can hold several files with the same name, a folder on this computer can't. All of them come: one under its own name, the
others with a number, such as `Report (2).pdf`. On Google Drive they keep their name. Edit, move or delete one here and that very file changes there; give
it another name here and it has that name on Google Drive too.

A number belongs only to this computer, so its plain name is still taken on Google Drive. When you make a new `Report.pdf` here while only
`Report (2).pdf` is left, the new file isn't uploaded, and Asya Drive tells you which file has the name: "On this computer that one is called
“Report (2).pdf”." Rename either of the two, and both sync.

## Google's documents

Docs, Sheets, Slides and the like have no file that could be downloaded. The folder holds a small link for each, which opens the document in your browser.
You can move and rename the link, and the document moves with it.

When you delete such a link, Asya Drive asks before the document itself goes to Google Drive's trash. Google deletes what is in there for good after 30 days.

## Settings

![The settings](pictures/settings-light.png)

`Ctrl+,` opens them. They apply at once.

| Tab | What is there |
| --- | --- |
| General | start at login, the icon in the tray, light or dark, the desktop's title bar in place of our own (where the desktop has one), quit |
| Sync | **Pause large transfers on metered networks**: files over 10 MB wait, small ones still sync |
| Accounts | the name of each account, its storage, its client ID, **Sign out** |
| About | the version, **Check for a new version**, the licences, **Save diagnostics** |

## Keyboard shortcuts

Everything can be done with the keyboard. `Ctrl+?` shows this list in the window.

| Key | What it does |
| --- | --- |
| `Ctrl+N` | add an account |
| `Ctrl+1` … `Ctrl+9` | show account 1 to 9 |
| `Ctrl+O` | open the account's folder |
| `F5` | check for changes |
| `Ctrl+Z` | undo, while a message offers it |
| `Ctrl+Enter` | apply, on the page for choosing folders |
| `Esc`, `Alt+Left` | back |
| `F6` | between the sidebar and the page |
| `Ctrl+,` | settings |
| `Ctrl+PgUp`, `Ctrl+PgDown` | the settings' tabs |
| `Ctrl+?` | the list of shortcuts |
| `F10` | the main menu |
| `F9` | hide or show the sidebar |
| `Ctrl+W`, `Ctrl+Q` | close the window; syncing goes on |

## Without a desktop

`asya-drive-cli` does at a terminal what the window does, also on a machine without a desktop:

```bash
asya-drive-cli add onedrive      # sign in; the address can be opened on another device
asya-drive-cli setup             # choose the folder and start
asya-drive-cli status            # how it is going
asya-drive-cli issues            # files that don't sync, and why
asya-drive-cli conflicts         # files that changed in two places
asya-drive-cli choose --exclude /Photos
asya-drive-cli files             # what is on this computer, and what is online only
asya-drive-cli always-keep /Travel
asya-drive-cli free-up --all     # everything else is online only again
asya-drive-cli pause
asya-drive-cli resume
asya-drive-cli sites marketing   # SharePoint sites with that name
asya-drive-cli add-library https://contoso.sharepoint.com/sites/marketing
asya-drive-cli stop-library "Marketing - Documents"
asya-drive-cli new-version       # is there a newer one? Nothing is downloaded
```

A command that removes something shows it first and asks. With `--json` the answer is made for scripts. `man asya-drive-cli` has every command and option.
A keyring is needed here too, and it has to be unlocked.

## Privacy

- Asya Drive talks to Microsoft for a OneDrive account and to Google for a Google Drive account, and to nobody else. We have no server, and there is no
  telemetry. It never looks for a new version by itself. Only when you press **Check for a new version** in Settings › About, or use
  `asya-drive-cli new-version`, does it ask GitHub, which learns your internet address and nothing about you or your files.
- Your sign-in, and for Google the client's secret, is in your keyring only.
- On this computer Asya Drive keeps the names, sizes and times of your files in `~/.local/state/asya-drive`, so that it knows what changed.
- **Save diagnostics** makes an archive for a problem report. You see what is in it before it is saved, and nothing is sent.

## When something fails

- **"Asya Drive stopped"**: the background service has ended. After an error it starts again by itself, in a few seconds the first time; if it fails
  again and again, it stays ended. Press **Start again** to start it at once.
- **"Asya Drive can't trust its background service"**: the program that answers is not the one that was installed. Install the package again. A version you built
  and started by hand is refused as well.
- **"Sign-in didn't work"**: **Show details** has the code of the error and what the service said.
- **A file is missing.** Look in the trash of this computer, then in the recycle bin or trash of the drive, then in **Files that can't sync**.
- **What did it do?** On Linux, `journalctl --user -u asya-drived` shows the background service's log.

Then please [report it](https://github.com/dogusp/asya-drive/issues), with the diagnostics if you like.

## What Asya Drive does not do

- **Browse or share files.** Your file manager and the drive's web page do that.
- **Sync shared folders, OneNote notebooks and shortcuts to other drives.** They stay on the drive as they are.
- **Replace a backup.** What you delete or spoil on one side is deleted or spoiled on the other.
- **Download everything for your backup program.** Where files download when they are opened, programs made for backups (restic, Borg,
  rclone and others) can't read the ones that are online only, and report them. Choose **Always keep on this device** for what
  belongs in the backup. A backup of the hidden folder beside it, whose name ends in "(Asya Drive)", has empty files in their place.
