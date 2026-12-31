# Roadmap

What Asya Drive is made of and what comes later. What changed in each version is in the [changelog](../CHANGELOG.md). Tasks
and their state are kept outside this repository, in the owner's own notes.

## The first release, 1.0.0

It has everything in the table, on Linux, Windows and macOS. The letters are used in the other documents and in the code.

| | Part |
| --- | --- |
| M0 | The daemon, the window and the command line, joined over D-Bus |
| M1 | Signing in to OneDrive, personal and for work or school |
| M2 | The drive's folder tree, kept current |
| M3 | Downloading a drive into a folder |
| M4 | Syncing both ways: conflicts keep both versions, many deletions stop and ask |
| M5 | Choosing folders, and deciding about conflicts |
| M6 | In the background: start at login, tray, notifications, sleep, metered network, diagnostics |
| G1, G2, G3 | Google Drive: signing in with a client of the user's own, reading, writing |
| W1, W2, W3 | Windows and macOS: every crate builds there, their files, their background services |
| W4, W5 | Windows and macOS: the window, and the packages (`.exe`, `.dmg`) |
| F1 | Files on demand: files that take no space until they are opened, in the planner and the database |
| F2, F3, F4 | Files on demand on Linux (FUSE), Windows (Cloud Files API) and macOS (File Provider) |
| F5, F6 | Files on demand in the window and the command line, tried with a real drive on each system |
| F7 | Optional add-ons for Dolphin and GNOME Files |

## 1.1.0, in the making

- **SharePoint libraries** of work and school accounts, each a folder of its own (ARCHITECTURE §5, DESIGN §22).
- **Uploads over 250 MB to organisations** after 1 April 2027: a second permission, asked for when a file needs it.
- **An AppImage and a Flatpak**, on the releases page only.
- **Files with the same name on Google Drive** all come, with a number.

## Later

- **More drives** (phase 4): OneDrive's shared folders, Dropbox, Box, Nextcloud and WebDAV; a folder of
  the drive as the synced one; links to share.
- **Less memory** for very large drives.

## Decisions still to make

- **Servers with nobody logged in:** they need a second store for keys beside the Secret Service (ARCHITECTURE §8).
- **Systems without a systemd user manager:** the check of the daemon refuses there today. A weaker one is taken only once it
  is proven (ARCHITECTURE §4).
