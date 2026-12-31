# Asya Drive in the file managers

Optional add-ons for Dolphin and GNOME Files, on Linux only: Windows and macOS bring the menu and the marks
themselves. What the user sees is `docs/DESIGN.md` §20.12.

| | Dolphin | GNOME Files |
| --- | --- | --- |
| Package | `asya-drive-dolphin` | `asya-drive-nautilus` |
| Right-click menu | `KAbstractFileItemActionPlugin` | `NautilusMenuProvider` |
| Mark on the icon | `KOverlayIconPlugin` | an emblem, `NautilusInfoProvider` |
| Column in the list | not possible | `NautilusColumnProvider`, "Availability" |
| Runs with | Dolphin on KDE Frameworks 6.13 or newer | Files 48 or newer (`libnautilus-extension-4`) |

`core/` is what both share, in C. `dolphin/` and `nautilus/` hold only what each of them asks for.

## How it works

- **Where our folders are** comes from `/proc/self/mountinfo`: the mounts of the type `fuse.asya-drive` that this user
  made. That is the kernel's own list; reading it never touches the mounted folder. No mount, no menu and no marks, so
  an add-on without a running Asya Drive is silent.
- **What a file is** comes from one extended attribute, `user.asya-drive.state`, which `crates/vfs` answers from memory.
  It is asked for on a thread of its own, never on the one that draws, and opens no file.
  One exception to waiting for nothing: Dolphin's menu waits up to 50 ms for the answers when it doesn't know them all,
  because Dolphin's selection mode makes its buttons once and never corrects them.
- **What the user chooses** goes to `asya-drive-cli`, which the daemon knows. It is started directly, without a
  shell, and reads the paths from its standard input, each ended by a NUL byte.
- **When something changed** the daemon's signal `FilesHereChanged` says so; then the marks are read again, at most once
  a second and never for more than a tenth of the time. The add-ons call no method of the daemon.

## The attribute

`<place> <keep>`, two words with one space; whatever follows is for later versions, and an unknown word is as good as
none.

| `<place>` | |
| --- | --- |
| `online` | online only; of a folder: everything in it |
| `partly` | a folder with both in it |
| `here` | on this computer, whole; of a folder: everything in it |
| `downloading` | being fetched |
| `not-synced` | in the folder, but it doesn't sync |

| `<keep>` | |
| --- | --- |
| `no` | |
| `kept` | always kept, chosen for this very file or folder |
| `kept-by-folder` | always kept because a folder above it is |

Read-only, answered by name only and never listed, so that no copy of a file takes it along.

## The calls

```text
asya-drive-cli download    --from-file-manager
asya-drive-cli always-keep --from-file-manager
asya-drive-cli always-keep --from-file-manager --stop
asya-drive-cli free-up     --from-file-manager
```

`--from-file-manager`: absolute paths on this computer come on standard input, each ended by a NUL byte; nothing is
asked and nothing printed; it ends as soon as the daemon has taken the request, and the daemon tells in a notification
what can't be done. When it can't reach the daemon, it tells that itself.

It waits at most 25 seconds for each of the two, the start of the daemon and its answer. A daemon that got the request and
doesn't answer may still do it, and the notification says so.

The exit status is 0 when the daemon took the request, and 1 or 3 when it didn't and the user was told. Nobody could tell the
user when the program can't be started at all, is so old that it doesn't know the call (2), or failed where no notification
can be shown (6). Then the menu closes and the mark stays as it was. One line without file names goes to the file manager's
log (`journalctl --user -b`, "could not do or tell a choice in the menu"). Without the program there is no menu in the first
place, and the packages need it, so the first two take a broken installation. The statuses are in `cli/src/exit.rs` and
`core/asya_drive_files.h`; a test of the command line compares them.

## Building

```bash
cmake -S file-managers -B /tmp/asya-drive-file-managers -DCMAKE_INSTALL_PREFIX=/usr
cmake --build /tmp/asya-drive-file-managers
ctest --test-dir /tmp/asya-drive-file-managers --output-on-failure
```

`-DASYA_DRIVE_DOLPHIN=OFF` or `-DASYA_DRIVE_NAUTILUS=OFF` leaves one out. The tests need `dbus-daemon`, Python 3 and a
build folder on a file system with user attributes (ext4, btrfs, xfs, overlayfs). They open no window; the one for
Dolphin follows `ASYA_DRIVE_TEST_SCREEN` all the same. `-DCMAKE_C_FLAGS=-fsanitize=address,undefined` makes `core`'s
test a check of its memory as well.

The packages: `packaging/file-managers.sh` (at its top is how).

## Trying it by hand

With made-up files only, in an account whose files download when they are opened, first in Dolphin, then in GNOME Files,
light and dark:

1. Restart the file manager after installing (`nautilus -q`; close every Dolphin window). Open the account's folder:
   clouds on what is online only, a ring with a check on what is here, a filled one on what is always kept.
2. Right-click an online-only file, **Download now**: the mark turns to the arrow, then to the ring, without a reload.
3. **Always keep on this device** on a folder: its files get the filled mark. Right-click it again: **Stop always
   keeping on this device**. Right-click a file in it: "Always kept with its folder", greyed.
4. **Free up space** on a file that is here: the cloud comes back. On one that is open and changed: it stays, and a
   notification says why.
5. Select several, files and a folder together: one menu, and it does all of them.
6. Files called `--stop`, `a b`, `two⏎lines`, `$(x)` and one that isn't UTF-8: the right file is changed. In Dolphin the last
   has neither a mark nor a menu.
7. Outside the folder, on the folder itself, and in a second account that keeps everything: no menu, no mark.
8. Copy a file with a mark to another folder with the file manager: the copy has none (`getfattr -d` shows nothing).
9. A folder with 10,000 files: scrolling stays smooth, and nothing is downloaded (`asya-drive-cli status`).
10. `systemctl --user kill --signal=STOP asya-drived`: the file manager's other folders go on working. `--signal=CONT`: the
    marks come back.
11. Quit Asya Drive, and open the folder: no menu, no marks, no message. Start it, reload: they are back.
12. Two SharePoint libraries of one organisation: marks and menus in both, none in the organisation's folder around them. Files of
    both selected together: one menu. **Stop syncing** one: its whole files stay without marks, and the other goes on.
13. GNOME Files, list view, **⋮ › Visible Columns › Availability**: the same in words. Listen to it with Orca.
14. Dolphin: Settings › Configure Dolphin › Context Menu: "Asya Drive" can be turned off.
15. Remove the package, restart the file manager: nothing is left.
