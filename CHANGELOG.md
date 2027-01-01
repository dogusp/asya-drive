# Changelog

What changed in each version of Asya Drive, for the people who use it. The form is
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), the versions follow
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [1.1.1] - 2027-01-01

### Fixed

- SharePoint libraries: when you lost access to the first file you had put into a library, before SharePoint said whether others can see it, nothing else was
  uploaded to that library. Now Asya Drive goes on with the next file.

### Security

- The library for D-Bus, `zbus`, is the version in which another program on your computer can no longer keep the background service from answering
  (RUSTSEC-2026-0752). Your files and accounts were never within reach through it.

## [1.1.0] - 2027-01-01

### Added

- SharePoint libraries, for work and school accounts. **Add a library** below the account finds the sites you follow and others by name, or takes the address
  of a library from your browser. Each library is a folder of its own, such as `~/Contoso/Marketing - Documents`, with a page, a state and folders to choose.
  A library that takes no changes from Asya Drive is only read, and its page says why. When you lose access to one, your files here stay.
  What somebody deletes in a library leaves this computer six hours later at the earliest, as SharePoint may say the same of what is only hidden from you.
  `asya-drive-cli` has `sites`, `libraries`, `add-library` and `stop-library`.
- Uploads over 250 MB to work and school accounts go on after Microsoft asks for a permission of its own for them, from 1 April 2027: you allow it in your
  browser when the first such file needs it.
- An AppImage: one file with everything in it, for Linux distributions without a package of ours. Files that download when you open them work in
  it too. It starts at login if you want it, also after you moved the file and opened it once.
- A Flatpak, to download here; it is not on Flathub. It has everything but files that download when you open them.

### Changed

- Files with the same name in one folder of Google Drive all come to this computer: one under its own name, the others with a number, such as
  `Report (2).pdf`. Their names on Google Drive stay as they are. Folders with the same name are still listed for you to rename.
- On macOS the window has the system's own three buttons at the left of its title bar, with full screen and tiling, and is resized by its
  edges. **⌘M** minimises it and **⌃⌘F** goes to full screen and back. A double click on the title bar does what you chose in System
  Settings.
- The mark beside an account in the sidebar has another shape for each state, not only another colour: a disc for up to date, a ring while files are
  on their way, two bars for paused, an exclamation mark for what needs attention.
- On Windows 11 the snap layouts open over the maximise button, and the window can be snapped with **Win+Z** and with **Win** and the arrow
  keys.

### Fixed

- When the background service was killed just as the upload of a new file began, a work account's OneDrive kept an empty file of
  that name. The file here waited for minutes and was then listed as changed in two places. Now it goes on where it was.
- While Asya Drive waits for OneDrive to tell of a change it asks less and less often, once a minute at most. It could ask every
  second.
- An online-only file that you take out of the trash opens at once. Until its original was out of Google Drive's trash too, for a few
  seconds, it gave an error; now it waits for that.
- A Google document that was deleted for good is no longer listed as in Google Drive's trash after you ask to restore it.
- An online-only file from the trash that stands for an older version of a file you edited since can't be opened. Its details now say of which
  file it is a version, and that Google Drive or OneDrive may still have it in the version history.
- Adding a drive with many files takes far less time when files take no space until you open them: new files are written to the disk
  many at a time.
- On Windows and macOS the background service starts again by itself after a crash, as it does on Linux, whether or not Asya Drive starts at
  login. If it fails again and again it stops trying. **Quit** is still the end.
- **Start at login** stays as you chose it when Asya Drive is removed and installed again, with the .rpm and on Windows. Removing 1.0.0
  itself still turns it off.
- The name of an account that is still being typed is saved when you quit Asya Drive from the tray or with `asya-drive-cli quit`. The background
  service could be gone before it had the name.
- With more than 500 files that changed in two places, the line about those that can't be listed now counts all of them, not only those of
  the part you look at.
- **Keep both for all** covers every file that changed in two places up to the newest one you were shown, also after you scrolled far down a very
  long list. The first ones could be left out.
- While files are on their way, "… left" is no longer said when the size of one of them isn't known, and what else is still to be done is
  said beside it. While a large drive was being added it read as if a few small files were all that was left.
- `asya-drive-cli` writes sizes under 1 KB as "11 bytes".
- In Explorer on Windows each folder has its own name, such as "Asya Drive - OneDrive". All were called "Asya Drive".
- On Windows a folder that another program keeps in sync, such as a library that OneDrive syncs, is no longer accepted.
- Files over 250 MB that need a permission of a work account no longer always send you to your administrator: that isn't always who has to
  agree.
- After **Ctrl+1** to **Ctrl+9**, pressed quickly after another account was chosen, the keyboard is on the account's page and no longer
  stays in the sidebar.

## [1.0.0] - 2026-12-31

The first release.

### Added

- Sign in to OneDrive, personal, work or school, through your browser; the sign-in is kept in your
  desktop's keyring and nowhere else.
- A folder on this computer that is kept in step with your OneDrive, both ways: what you add, change,
  move or delete on one side is done on the other too. When a file was changed in both places, both
  versions are kept; what was replaced or deleted goes to the trash here and to the recycle bin on
  OneDrive; when very much would be deleted at once, Asya Drive stops and asks.
- Google Drive, with a client you make at Google yourself: Asya Drive leads you through it. A folder is kept in
  step with My Drive as with OneDrive. Google's own documents have no file, so the folder holds a link to
  each, which you can move and rename; when you delete one, Asya Drive asks before the document goes to the
  trash there. `asya-drive-cli documents` shows and answers that without a desktop.
- Choose which folders of the drive are kept on this computer, also later on. A folder you leave out goes to
  the trash here and stays on the drive; what you changed or added in it is uploaded first, and files the
  drive doesn't take stay. `asya-drive-cli choose` shows what a choice does before it asks.
- Files that take almost no space until you open them, on Linux, Windows and macOS: every file is in the folder and downloads when a program opens
  it. Choose what is always kept on this computer, and free the space of what is safely on the drive. When a file can't be
  opened, a notification says why. Before you remove Asya Drive, `asya-drive-cli before-removal` makes such a folder an
  ordinary one again.
- When a file changed in two places, look at both versions and keep one or both. The one you don't keep goes
  to the trash, and nothing happens to a version that changed after you looked.
  `asya-drive-cli conflicts` does the same without a desktop.
- A background service that starts when it is needed and goes on where it stopped, and a window that
  shows its state.
- `asya-drive-cli`, a command line that works without a desktop: `accounts` and `folders` show the
  accounts and the folders on their drives, `setup` chooses the folder an account is synced with,
  `status` and `issues` show how syncing goes and which files don't sync, `pause` and `resume` stop
  and continue it. When syncing stopped for a decision, `review`, `locate` and `use-new-drive` show what
  it is about and take the answer; a script has to name what it agrees to, and with
  `--as ADDRESS` whose account it means. `settings` shows and changes the settings, `quit` stops Asya Drive.
  `add` and `sign-in` add an account and sign it in again, also on a machine without a browser: open the
  address on another device and paste the one it ends at, or for OneDrive ask for a code with `--device-code`.
- Asya Drive starts at login, shows an icon in the tray where the desktop has one, and tells you with a
  notification when something needs you. On a metered network files over 10 MB wait, unless you say
  otherwise. Each of these can be turned off, and none is needed: it works without a desktop too.
- `asya-drive-cli new-version` asks GitHub whether there is a newer version and says how to install it. Asya
  Drive never asks by itself, and downloads nothing.
- An installer for Windows, which needs no administrator, and a disk image for macOS, for Apple silicon and Intel. Both
  can go over an older version, and removing them leaves your files where they are. They have no paid certificate, so
  Windows and macOS warn once for each version you download; the guide shows what to do.
- Packages for Fedora, openSUSE, Debian and Ubuntu.

[Unreleased]: https://github.com/dogusp/asya-drive/commits/main
