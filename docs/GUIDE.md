# Asya Drive: user guide

How to use Asya Drive, from the first sign-in to the day something goes wrong. [README](../README.md) says what it is.

> **Not released yet.** Asya Drive has been built and tested on Linux alone, against stand-ins for Microsoft and Google. Don't use it with files
> you have no other copy of. What this guide says of Windows and macOS is what the first release is to do; where they differ it will say so.

## Contents

- [Installing](#installing)
- [Adding an account](#adding-an-account): [OneDrive](#onedrive), [Google Drive](#google-drive), [removing one](#removing-an-account)
- [The folder](#the-folder)
- [The window](#the-window)
- [What happens to a file](#what-happens-to-a-file)
- [Choosing folders](#choosing-folders)
- [Files that changed in two places](#files-that-changed-in-two-places)
- [When syncing stops and asks](#when-syncing-stops-and-asks)
- [Files that can't sync](#files-that-cant-sync)
- [Google's documents](#googles-documents)
- [Settings](#settings)
- [Keyboard shortcuts](#keyboard-shortcuts)
- [Without a desktop](#without-a-desktop)
- [Privacy](#privacy)
- [When something fails](#when-something-fails)
- [What Asya Drive does not do](#what-asya-drive-does-not-do)

## Installing

There is no release to download yet. [README](../README.md#installing) lists the packages that are being prepared, and
[packaging](../packaging/README.md) shows how to build one yourself.

On Linux, Asya Drive keeps your sign-in in a keyring that offers the Secret Service, such as GNOME Keyring, KWallet or KeePassXC. GNOME and
KDE Plasma bring one. Without a keyring no account can be added, and Asya Drive says so.

## Adding an account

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

## The folder

Asya Drive proposes a folder in your home folder, such as `~/OneDrive`. Any other one will do, as long as it is on a disk of this computer.

If there are files in it already, they are merged with the drive: what is only here is uploaded, what is only there is downloaded, and a file that
differs is kept in both versions. Nothing is overwritten.

Syncing goes **both ways**. What you change or delete in the folder is changed or deleted on the drive too, and the other way round.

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
- **It is open in another program.** It syncs once it is saved and closed.
- **The drive is full, or this disk is.** It waits for space.
- **It is a link, a socket or another special file.** Asya Drive doesn't follow links.
- **You may not change it.** Somebody shared it with you for reading only. Your version stays here.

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
| About | the version, the licences, **Save diagnostics** |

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
asya-drive-cli pause
asya-drive-cli resume
```

A command that removes something shows it first and asks. With `--json` the answer is made for scripts. `man asya-drive-cli` has every command and option.
A keyring is needed here too, and it has to be unlocked.

## Privacy

- Asya Drive talks to Microsoft for a OneDrive account and to Google for a Google Drive account, and to nobody else. We have no server, and there is no
  telemetry. It doesn't look for new versions either.
- Your sign-in, and for Google the client's secret, is in your keyring only.
- On this computer Asya Drive keeps the names, sizes and times of your files in `~/.local/state/asya-drive`, so that it knows what changed.
- **Save diagnostics** makes an archive for a problem report. You see what is in it before it is saved, and nothing is sent.

## When something fails

- **"Asya Drive stopped"**: the background service has ended. Press **Start again**.
- **"Asya Drive can't trust its background service"**: the program that answers is not the one that was installed. Install the package again. A version you built
  and started by hand is refused as well.
- **"Sign-in didn't work"**: **Show details** has the code of the error and what the service said.
- **A file is missing.** Look in the trash of this computer, then in the recycle bin or trash of the drive, then in **Files that can't sync**.
- **What did it do?** On Linux, `journalctl --user -u asya-drived` shows the background service's log.

Then please [report it](https://github.com/dogusp/asya-drive/issues), with the diagnostics if you like.

## What Asya Drive does not do

- **Show files that are not downloaded.** Every file of the folders you keep takes its space here. Files on demand are planned for a later version.
- **Browse or share files.** Your file manager and the drive's web page do that.
- **Sync shared folders, OneNote notebooks and shortcuts to other drives.** They stay on the drive as they are.
- **Replace a backup.** What you delete or spoil on one side is deleted or spoiled on the other.
