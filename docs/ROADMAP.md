# Roadmap

What Asya Drive is made of and what comes later. What changed in each version is in the [changelog](../CHANGELOG.md). Tasks
and their state are kept outside this repository, in the owner's own notes.

## The first release, 1.0.0

It has everything in the table, on Linux, Windows and macOS. Nothing has been released yet: all of its code is written, and
it goes out when every part was tried on all three systems, with real accounts too. The letters are used in the other
documents and in the code.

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

## Later

- **The Flatpak**, for other distributions and older ones: it is built and checked, but its window does not accept its own daemon
  until the handshake between the two is built (ARCHITECTURE §4). Until then no release has one.
- **Google Drive for everyone** (phase 2): a client of our own at Google, so that nobody has to make one. Google asks for a
  verification and perhaps a yearly security assessment.
- **Uploads over 250 MB to some organisations** after 1 April 2027: a second permission at sign-in, for SharePoint
  (ARCHITECTURE §5).
- **More drives** (phase 4): OneDrive's shared folders, SharePoint libraries, Dropbox, Box, Nextcloud and WebDAV; a folder of
  the drive as the synced one; links to share.
- **Less memory** for very large drives.

## Decisions still to make

- **The scope and the client secret of a client of our own at Google:** the full `drive`, with its assessment, or
  `drive.file`, which only sees files the app made or the user picked; and how a secret that Google calls not confidential
  gets into a public repository.
- **Servers with nobody logged in:** they need a second store for keys beside the Secret Service (ARCHITECTURE §8).
- **Systems without a systemd user manager:** the check of the daemon refuses there today. A weaker one is taken only once it
  is proven (ARCHITECTURE §4).
