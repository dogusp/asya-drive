# Architecture

This is the plan the code will follow. When the code and this file disagree, one of them is wrong:
fix it in the same change.

## 1. Goals that shape every decision

1. **Never lose a file.** A sync client that deletes the wrong thing is worse than none. Every rule
   below gives way to this one.
2. **Linux, Windows and macOS** (the owner's decision, 2026-12-29; until then Linux only). The first
   release has all three. Linux, which has no official client, is built first and for all of it: any
   distribution, any desktop (GNOME, KDE Plasma, Xfce, Cinnamon, tiling window managers) and sessions
   without a desktop (§8, "Secrets", says what those need). Where this file speaks of Linux's own means
   (D-Bus, the Secret Service, inotify, portals), that is how it is done on Linux; what takes their place
   on Windows and macOS is in §8, "Windows and macOS".
3. **The same product on every desktop.** The app draws its own controls; nothing depends on KDE,
   GNOME or any desktop's style. Only freedesktop standards and portals are used.
4. **Native, light and quiet.** It runs in the background all day: low memory, no CPU at rest,
   no busy polling. With the window closed, Qt is not loaded at all (§4).
5. **Free, open, private.** GPL-3.0-or-later, no server of ours, no telemetry.

## 2. Languages and the boundaries

| Layer | Language | Owns |
| --- | --- | --- |
| Core | **Rust** (edition 2024, stable toolchain) | accounts, sign-in, provider clients, the sync engine, the state database, every rule |
| Daemon | **Rust** | runs the core in the background, serves it over D-Bus, the tray icon; no Qt |
| Window | **Rust with `cxx-qt`** + **QML** (Qt Quick) | a D-Bus client of the daemon: Qt models fed from it, drawing and input |
| CLI | **Rust** | a D-Bus client of the daemon, for terminals and headless machines |
| Files on demand | **Rust** (FUSE) | showing remote files in the local file system (§7) |

**The boundary rules:** QML never decides anything; the core never knows about pixels; the window
and the CLI never touch the state database or a provider: everything goes through the daemon.

## 3. Repository layout (planned)

```
Cargo.toml                 workspace
crates/
  drive-model/             plain types: Account, Item (file/folder), ItemId, Revision, Hash… (no I/O)
  auth/                    what every provider's sign-in shares: PKCE, the loopback listener, device codes, token requests, the session, the HTTPS client (§5, "The sign-in code")
  remote/                  the Remote trait every provider implements (§5)
  onedrive/                Microsoft Graph drive client, and what is Microsoft's of the sign-in (addresses, tenants, `AADSTS` codes, identity, SharePoint's token)
  gdrive/                  Google Drive API v3 client (G1 to G3)
  local/                   the only code that touches the user's files: checking a sync root, scanning, hashing, writing, moving, trashing (§6)
  watch/                   inotify over a whole sync folder: tells the engine where to look again, never what happened (§6)
  state/                   SQLite, one file per account: the remote tree and its delta link, selective-sync exclusions, sync roots and the base (§6)
  sync/                    the sync engine: compare, plan, execute, conflicts (§6)
  desktop/                 freedesktop integration: trash, notifications, portals (the sign-in browser), the tray icon, inhibit, network (§8)
  secrets/                 refresh tokens in the Secret Service: our own client of its D-Bus API (§8)
  ipc/                     the D-Bus interface (zbus): types and proxies shared by daemon, window and CLI
  log/                     logging for daemon, window and CLI: the filter and the escaping, capped formatter (§12)
  core/                    the engine host: accounts, scheduling, commands in, events out
  vfs/                     FUSE file system (fuser), files on demand
  file-provider/           files on demand on macOS: what the File Provider extension shows and brings back (§7)
  test-bus/                for tests only: a private D-Bus session bus (its own dbus-daemon, activatable services)
macos/file-provider/       the File Provider extension (Swift), its build and its trial
daemon/                    asya-drived: main.rs, the D-Bus service, wiring the tray icon from desktop/
app/                       Asya Drive: the window
  src/                     main.rs, the cxx-qt bridge (D-Bus → Qt models)
  qml/                     accounts, status, activity, conflicts, settings, our controls
  resources/               bundled fonts and icons
cli/                       asya-drive-cli
file-managers/             optional add-ons for Dolphin (C++) and GNOME Files (C): menu and marks (§7, DESIGN §20.12)
packaging/
  flatpak/                 io.github.dogusp.AsyaDrive (sync-folder mode)
  rpm/ deb/                native packages (needed for files on demand, §9)
  systemd/                 the user unit for the daemon
  dbus/                    the D-Bus activation file
docs/
```

Folder names are short; Cargo package names carry the project's prefix (`asya-drive-core`,
`asya-drive-sync`…), so none clashes with a crate of the standard library such as `core`.

## 4. Processes, threads and data flow

**Two processes** (decided 2026-12-15): the daemon `asya-drived` runs the engine; the window
`asya-drive` is started only when the user wants to look at something and exits when closed.

- **Why:** at rest the daemon is a small Rust process; Qt (tens of megabytes) is loaded only while
  a window is open. The same daemon serves machines without a desktop, the CLI talks to it the same
  way the window does, and a crash in the interface never stops a sync.
- **IPC:** the D-Bus session bus through `zbus` (pure Rust). The daemon owns
  `io.github.dogusp.AsyaDrive.Daemon`; the application id `io.github.dogusp.AsyaDrive` belongs to the
  window, which uses it to stay single-instance (starting the app again raises the open window).
  The window claims it before Qt starts, without queueing, and serves the freedesktop
  `org.freedesktop.Application` interface at `/io/github/dogusp/AsyaDrive` (2026-12-15): a second
  start finds the name taken, **checks the holder** with the daemon's own caller rules
  (`CallerPolicy` in `crates/ipc`: same user, a pidfd from the bus, same security label, same
  pid, mount and user namespaces, no `/.flatpak-info`) plus the same executable file (device and
  inode of `/proc/<pid>/exe` and `/proc/self/exe`), then calls `Activate` on the checked unique
  name with its launch ids (the activation token and the startup id, each only when 1 to 512
  bytes of printable ASCII) and exits with status 0 before loading Qt. A holder that is not this
  program gets nothing and is logged with its pid and control group: a launch token lets whoever
  holds it take the focus (2026-12-15, the security review). With no answer within one 5-second
  deadline for the whole claim, an error, a holder that is not ours, or no session bus, the start
  opens its own window. The ids leave the environment while `main` still has one thread (checked
  in `/proc/self/task`), and reach the compositor as values, never through the environment again
  (DESIGN §4.1). `Activate` changes nothing but the window's visibility and focus, so it needs no
  caller check; it is coalesced (one showing queued at a time, token-less requests at most once a
  second), answered only once the window has taken the request to show itself, and refused once
  the window is closing (as is a request it had not yet taken), and the name is given up as soon
  as the event loop ends, so a start at that moment opens its own window. `SIGTERM` and `SIGINT` close the
  window through the same path. `Open` and `ActivateAction` answer "not supported". The desktop
  entry has no `DBusActivatable`: the bus never starts the window. In the Flatpak the holder
  cannot be proven from `/proc`; there it answers the second start with the Flatpak's handshake
  (below), which every window in the Flatpak serves (2026-12-31; DESIGN §4.1).
  The interface lives in `crates/ipc`: commands as methods, state as properties, events as signals.
  It is served at `/io/github/dogusp/AsyaDrive/Daemon` as `io.github.dogusp.AsyaDrive.Daemon1`; the
  trailing number is its major version, and a change that breaks clients becomes `Daemon2`, served
  beside it. M1's members are below ("The interface in M1"), with the table of signatures in
  `crates/ipc/src/lib.rs`. The daemon's own errors use only
  names under `io.github.dogusp.AsyaDrive.Error.`; clients read every `org.freedesktop.DBus.Error.*`
  reply as coming from the bus (zbus keeps no sender for those), so the daemon never sends one
  itself, and a test of the interface enforces it.
  It carries file names, states and progress, **never tokens, pre-authenticated URLs or file
  contents**. Every argument is untrusted input: paths are confined to the sync roots and checked
  in the daemon.
- **Who may call:** the session bus is no boundary against the user's own unsandboxed programs, but
  sandboxed ones are kept out. The daemon identifies each caller with `GetConnectionCredentials`,
  through its `ProcessFD` (a pidfd) only, never a bare pid. Natively, a caller counts as unsandboxed
  only when it shares the daemon's pid, mount and user namespaces, has no `/.flatpak-info` and runs
  under no confining security label (such as a `snap.*` AppArmor profile); everything else is
  refused, including a CLI run inside toolbox or distrobox, which gets a clear message to run it on
  the host. In the Flatpak every `flatpak run` has its own pid namespace, so our window and CLI
  cannot be recognised by pid. They share a key instead, in a folder that Flatpak gives to our app's
  sandboxes only, and each side proves to the other that it holds it: "The Flatpak handshake", below.
  The bus proxy is the first boundary there (other apps cannot see our name
  without `--talk-name`); apps with `--socket=session-bus` that do not hold the key are
  refused. "Own window and CLI" means, natively, that the caller's executable is one of our
  installed binaries, and in the Flatpak a connection that proved to hold the key: a guard against
  mistakes and against other sandboxed apps, not against the user's own unsandboxed programs, which
  can run our CLI. The methods that can hand data out or remove files or the safety net (approving a
  stopped mass deletion, changing the safety limits, adding an account or a sync root, moving or
  rebinding a sync root, excluding folders, resolving a conflict by keeping one copy, signing in
  again, changing the client id, removing an account, preparing diagnostics, listing what is only on
  OneDrive, changing the skipped-file patterns, opening a file, renaming an account, quitting, later
  creating share links) are accepted only from our own window and CLI; `docs/DESIGN.md` marks each
  method's callers. Signals and property changes reach every listener on the bus, so the caller
  check cannot cover them: signals that carry own-only data are sent only to our own connections,
  and own-only properties are read through calls and announce a change by name only, never with
  their values. A change waiting in an Undo window is held, released, committed or cancelled only by
  the bus connection that made it; change ids are random 128-bit values. Every argument is bounded:
  lists and pages have a maximum length, ids are checked for shape and for belonging to the caller's
  account, choices are enums, names are trimmed and have no control or bidirectional characters,
  paths are UTF-8 and at most `PATH_MAX`. The sign-in browser is opened by the daemon through the
  OpenURI portal, or where there is none through `xdg-open` in a transient systemd unit of its own
  (§8), never as its own plain child process (that would inherit the unit's sandbox and die with
  the daemon); the window never opens a URL or path it received without showing it first.
- **One daemon per user:** owning the bus name is the lock. Another unsandboxed program of the same
  user could own the name first; D-Bus cannot defend against that, so a daemon that finds the name
  taken logs who owns it (unique name, pid, cgroup) to make a squatter visible. The daemon serves
  its object first, then asks for the name without queueing and without allowing replacement, so no
  other program can take it over; a second daemon exits with status 3 ("already running", never
  retried), a failure is status 1, a wrong command line status 2, an account file of a newer
  format status 4 (never retried either: only a newer Asya Drive can read it, and the daemon never
  overwrites it; 2026-12-15). Connecting to the bus and claiming
  the name are bounded (25 s, the bus's own activation timeout; exit 1 when it runs out), every
  method call has the same limit, and `SIGTERM` or `SIGINT` stop the daemon at any point, start-up
  included. The name is asked for only once a call to the daemon's own connection was answered
  (2026-12-22): zbus begins to take calls in the background and never answers one that comes
  before, and the call that started the daemon comes the moment it has the name. `SIGTERM` and
  `SIGINT` release the name and exit 0; so does the end of the session bus.
  The window starts the daemon through D-Bus activation once, when the window itself starts; after
  the user quits, or the daemon stops while the window is open, the window does not start it again
  until the user asks (`docs/DESIGN.md` §4.5) and leaves that page by itself when the name has an
  owner again. The activation file names `SystemdService=asya-drived.service`, so being activated and
  starting at login run the same unit.
- **Trusting the name's owner:** before the window or the CLI sends the daemon anything (a sign-in,
  `ReportView`, any method), it makes sure the owner of the bus name is our daemon, and from then on
  sends every call to that owner's checked unique name, never to the well-known name, checking again
  when `NameOwnerChanged` says the owner changed. Natively the daemon is not dumpable (§12), so its
  `/proc/<pid>/exe`, namespaces and root cannot be read even by the same user; the check asks the
  user's systemd manager instead, with the owner's `ProcessFD` from `GetConnectionCredentials`:
  `GetUnitByPIDFD` (systemd 253 and later) must name `asya-drived.service`, not transient, active,
  with the owner as its main process, and its `FragmentPath` and every one of its `DropInPaths`
  must be root-owned files in the system's unit folders (`/usr/lib/systemd/user`,
  `/usr/local/lib/systemd/user`, `/etc/systemd/user`). A unit file or drop-in the user wrote is
  therefore refused; what a program of the same user can still do is listed under "Out of scope"
  below. Every failure to read, every `EACCES` or `ENOENT`, and a session without a systemd user
  manager mean "not ours": the check fails closed, and the window then sends the owner nothing and
  says why (`docs/DESIGN.md` §4.5). In the Flatpak the window cannot see another sandbox's cgroup or
  processes, so the handshake proves the owner instead: the daemon's answer to the window's random
  value shows that it holds the key, which only our app's sandboxes can read.
  What this defends against: the bus proxy already keeps filtered apps away from our name, and a
  program that can own it anyway (an unsandboxed one, or an app with `--socket=session-bus` or
  write access to home) can also read the key and the user's files, so it is out of scope; the
  check catches stray programs that happen to own the name and makes sure nothing secret goes to
  them. The daemon's own checks of its callers (above) fail closed the same way: a caller that made
  itself non-dumpable, so its namespaces or `/.flatpak-info` cannot be read, is not treated as ours.

  **How it is built** (`crates/ipc`, `OwnerCheck`; decided 2026-12-15 with M1, hardened the same
  day after the security and code reviews):
  - **Nothing reaches an unchecked owner, not even `Version`.** Starting the daemon is
    `StartServiceByName`, which only the bus answers; then the check; then the version read,
    addressed to the checked unique name. A squatter receives no call at all. When the bus answers
    `ServiceUnknown`, `NameHasOwner` and `ListActivatableNames` decide: an owner is a daemon started
    without a service file (dbus-daemon looks for the file first), an activatable name means the
    start failed (dbus-broker's answer for a unit that failed), anything else nothing installed. A
    start that failed while the name has an owner by then says nothing of that owner (the bus alone
    answered), so the owner is checked and read like any other. `DaemonClient` is the one way to
    call the daemon: `clippy.toml` refuses `DaemonProxy::new` and `DaemonProxy::builder` outside
    `DaemonClient::proxy`, and the tests of the interface itself mark each use.
  - **The user manager is believed only once the system vouches for it.** The session bus lets any
    program of the user own `org.freedesktop.systemd1` where systemd does not, so its answers are
    not taken on the name alone. The check resolves the name's owner (`GetNameOwner`), takes its
    credentials (our own uid, a `ProcessFD` required) and the pid of that pidfd (the `Pid:` line of
    `/proc/self/fdinfo/<fd>`); then, on the **system** bus, where only root may own
    `org.freedesktop.systemd1`, it requires that name's owner to run as uid 0, asks it
    `GetUnitByPIDFD` with the session manager's pidfd, and requires `user@<uid>.service` whose
    `MainPID` is that pid. Every question goes to the checked unique names, with `NO_AUTO_START`,
    never to the well-known name; the vouched-for manager is kept with the checked owner and asked
    again only when it changes. systemd is asked on the session bus, not on its private socket:
    activation through `SystemdService=` already needs a bus that systemd runs with, and the manager
    answering there is the one that started the unit.
  - **The unit must be running the owner.** `ActiveState` must be `active` (while it is
    `activating`, which a `Type=dbus` unit is until the bus has seen its name taken, the check asks
    again every 50 ms within its bound), and the unit's `MainPID` must be the owner's pid. Being in
    the unit's cgroup is not enough: a program of the same user can write its pid to the unit's
    `cgroup.procs`.
  - **Bounds.** The whole check has 5 seconds (`OwnerCheck::check`; when they run out the window
    says "Asya Drive couldn't check it"); the version read that follows has the window's own limit
    (10 seconds). `connect` and `connect_on` are bounded as a whole to 25 seconds, the bus's own
    activation timeout.
  - **Errors, each a reason the window names** (DESIGN §4.5): no `ProcessFD`, another user, no unit
    for the process (`NoUnitForPID`), another unit, a transient one, a unit not active, an owner
    that is not the unit's main process, no unit file, the unit gone while asked, an untrusted file
    (with its path), no systemd manager on the bus, a manager the system does not vouch for, the
    system bus unreachable, systemd too old (`UnknownMethod` for `GetUnitByPIDFD`), the check out of
    time, any other systemd error. A process gone while asked (`UnixProcessIdUnknown`,
    `NoSuchProcess`) means the daemon is not running. Every other failure, the bus's own included,
    is "Not our service" with "Asya Drive couldn't check it", never "isn't answering": the owner was
    asked nothing. The checked owner is kept per connection by its unique name, which a bus never
    gives out twice, and carries the bus's id (`GetId`, the server GUID): `check` and
    `DaemonClient::new` refuse an owner checked on another bus.
  - **What "root-owned file in the folders" means.** The path systemd names must be absolute and
    lexically normal (no `.`, `..` or doubled `/`) and lie inside one of the three folders. It is
    then walked from `/`, one component at a time with `lstat`, following symbolic links (at most
    40) and judging every step: each folder, link and the file itself owned by root, and no folder
    or file writable by group or others, except a folder with the sticky bit (as NixOS's
    `/nix/store`, whose entries only their owner can change). The walk must end on a regular file
    it judged; a link that ends on a folder (`/`, `.`, `..`) is refused. A link's own mode is never
    used (Linux ignores it). The walk runs in `spawn_blocking`; any I/O error is a refusal. A user's
    own `~/.config/systemd/user/asya-drived.service` or `asya-drived.service.d/` is therefore refused,
    by design: a drop-in the user can write changes `ExecStart=`. Overrides go in
    `/etc/systemd/user/asya-drived.service.d/`.
  - **Out of scope: programs of the same user.** The check makes sure the owner is the unit the
    system installed, as systemd describes it now; it does not make the user's own account
    trustworthy. A program running unsandboxed as the user can still:
    - write a drop-in to `~/.config/systemd/user/asya-drived.service.d/`, `systemctl --user
      daemon-reload`, start the unit, then remove the drop-in and reload again: the running process
      came from the drop-in, but `DropInPaths` no longer names it. Comparing the unit's
      `ExecMainStartTimestamp` with the manager's last reload would catch this; it is a possible
      later hardening, not built now.
    - move its own process into the unit's cgroup (`cgroup.procs`): closed, since the owner must be
      the unit's `MainPID`.
    - change the manager's environment (`systemctl --user set-environment`, `environment.d`), and so
      what runs inside the trusted unit (`LD_PRELOAD`, `PATH`).
    - read what the daemon tells the window and the CLI (2026-12-15). Being "ours" and receiving a
      unicast signal give no secrecy from a program of the same user: it can start the installed
      `asya-drive` or `asya-drive-cli` itself and steer it (a fork and `exec` of our binary with its
      own arguments, or `ptrace` on it, since our clients stay dumpable), or watch the whole bus
      (`BecomeMonitor` is allowed to any connection of the bus's own user). So nothing the daemon
      sends is a secret: no token ever crosses the interface, and the sign-in address carries only
      the PKCE challenge, never the verifier.
    The check also does not look at `ExecStart=`: a root-owned unit file is trusted as root wrote
    it, wherever it points. DEVELOPMENT.md's recipe for running the build tree's daemon as the
    checked unit relies on that, and is a development-only setup removed afterwards.
  - **Consequences.** A distribution without systemd, or a session without a systemd user manager
    (a container, a hand-started `dbus-run-session`), is refused for now (the check fails closed):
    the window shows "This session has no systemd user manager, so Asya Drive can't check it." The
    `.rpm` and `.deb` install the unit to `/usr/lib/systemd/user` (packaging/README.md); an install
    by hand under `/usr/local` uses `/usr/local/lib/systemd/user`.
  - **Without a systemd user manager: a proposed fallback** (2026-12-15, from the security review,
    not adopted). Accept an owner that runs as our uid, has a `ProcessFD`, whose `NSpid:` in its
    fdinfo has a single entry (so it is in our pid namespace, not in a sandbox's), and that carries
    no confining snap or AppArmor label; the window would say that a weaker check was used. It is
    adopted only after it has been proven against a real Flatpak squatter started with
    `--own-name=io.github.dogusp.AsyaDrive`: the open question is which process and pid namespace
    `xdg-dbus-proxy` makes the bus report for such an owner. ROADMAP lists it under "Decisions still
    to make".
  - **For development only** (decided 2026-12-15): a daemon run from the build tree
    (`target/debug/asya-drived`, by hand or by the build-tree activation file in DEVELOPMENT.md) is
    refused like any other, because it is not the installed unit. A window or CLI built with
    **both** debug assertions and the non-default cargo feature `dev-unchecked-daemon`, and started
    with `ASYA_DRIVE_DEV_UNCHECKED_DAEMON=1` (exactly `1`), skips the check, logs a warning that it
    did, and pins to whoever owns the name. Two locks, because packagers can turn debug assertions
    on in a release build; without either, there is no code for the bypass, and a program that sees
    the variable logs that it ignores it and checks as always (CI runs the owner check's tests in
    release with the feature on, and fails when a shipped program's normal build enables it). The
    variable is read once from the process's own environment at start: only whoever starts the
    program can set it, and nothing on the bus can change it later. On Windows and a Mac such a build
    also reads `ASYA_DRIVE_DEV_PLACE`, a folder whose name gives another place than the user's: the
    CLI's tests run it against a daemon of their own there (2026-12-30).
  - **Tests** use a fake systemd on their private buses (`asya-drive-test-bus`'s `FakeSystemd`, with a
    unit folder the test owns) and a second private bus standing in for the system bus, whose fake
    system manager vouches for the first; never the bypass. The constructors that trust a test's
    folders and buses (`OwnerCheck::systemd_trusting`, `OwnerCheck::with_timeout`,
    `UnitFiles::trusting`, `SystemBus::at`) exist only with the `test-support` feature, which only
    dev-dependencies enable. The real path (the session and system buses, the real managers) is run
    in the systemd desktop test (`tools/desktop-tests`).
- **The Flatpak handshake** (`crates/ipc/src/linux/handshake.rs`; designed 2026-12-15, settled and written 2026-12-31).
  - **When it is used:** in the AppImage (§9), and when `/.flatpak-info` is there, at the root of the sandbox, where nothing inside can write. Then
    `OwnerCheck::for_this_program` and `CallerPolicy::installed` use it in place of systemd and `/proc`. Everywhere else neither of
    them does, the daemon does not serve it, and nothing is different from before.
  - **The key** is 32 random bytes in `/run/user/<uid>/app/io.github.dogusp.AsyaDrive/handshake-key`, mode 0600. Flatpak binds that folder into
    every sandbox of the app, always below `/run/user/<uid>`, and gives it to another app only when that one asks for
    `xdg-run/app/io.github.dogusp.AsyaDrive` by name. The key is made by the first program that needs it, whole or not at all (written
    beside it, then linked, which never replaces a file), and stays until the user's runtime folder goes at logout. The design had
    the daemon write a new one at each start; that was wrong: a second daemon, which finds the name taken only after its start, would
    have replaced the key under the first. A file that is a link, of another length or user, or readable by others is no key.
  - **The interface** is one of its own, `io.github.dogusp.AsyaDrive.Handshake1`, on the daemon's object:
    `Hello(ay random) → (ay random, ay proof)`, then `Prove(ay random, ay answered, ay proof)` with both random values again. Each has 32 bytes. A proof is
    HMAC-SHA256 with the key over eight parts, each after its length as 8 bytes, big-endian: `Asya Drive handshake 1`, `owner` or `caller` (who made it), the
    id of the bus, the well-known name it is about, the caller's unique name, the owner's, the caller's random value, the owner's. So a proof is worth nothing for
    another connection, a second time, for the other direction, or for the window's name in place of the daemon's; and a program between
    the two gets nowhere, as the two count in the names they see. `Hello` is good for one `Prove`, within 30 seconds. A wrong proof gets `NotAllowed`, a value of another length `InvalidArgument`.
  - **The owner keeps nothing of a `Hello`**, so strangers that say it without end keep nobody out (until 2026-12-31 at most 64 could be between the
    two, and they could fill that). Its random value holds what it has to know again: 8 bytes of time, 8 random ones, and 16 of an HMAC over these, the caller's
    value and both ends, under a secret that only this owner has and that ends with it. It remembers the last 1,024 values that were answered; only those it made
    itself, for that very caller, get in there. Dropping one gives nothing away: a right proof has made its caller one of ours already.
  - **Two buses at once:** the id is the bus's own answer to `GetId`, which `xdg-dbus-proxy` passes on, so all on one bus have the same, whichever way they
    came. Between two real buses nothing can be passed on. A program that plays a bus itself can say any id; whoever can put that before our programs
    has set the environment they start in, and is past what a handshake can do.
  - **What a stranger learns** that owns the name: that a window is there, and 32 random bytes. The rule that nothing reaches an
    unchecked owner has this one exception. The caller's proof goes only to an owner that proved itself first.
  - **A name for the caller.** `xdg-dbus-proxy` lets a program in a sandbox send a signal to one connection only when that connection has, or
    had, a name the app may talk to; that it called us gives no more than the right to be seen. The daemon's signals for one
    connection (the steps of a sign-in and of a sign-out, the end of a change that waited) would be dropped silently. So the caller takes
    `io.github.dogusp.AsyaDrive.Client.c<its unique name>_<16 hexadecimal digits>` before `Prove`. The digits come from the key, so nobody can take the name
    first; were it taken all the same, there is one more. In the AppImage there is no proxy, and no name is taken. The app may have every name below its id. The bus tells the daemon's
    proxy of it before `Prove` arrives.
  - **What else follows from the proxy:** the credentials of a connection are the proxy's, with its pid, so they are asked for nothing here, not even
    the user: only this user's programs can read the key.
  - **The daemon starts again:** the window sees a new owner of the name and does it once more. A key deleted meanwhile is made again
    by the next `Hello`. When none can be made (no folder), the daemon warns and goes on syncing, and its window says that it was refused.
  - **An owner that does not know it** (a native daemon installed beside the Flatpak, or a stray program) is `HandshakeError::Unknown`, one that
    answers wrongly `NotProven`, one that does not answer costs the owner check's five seconds. A second start of the window gives the window that is open one second and then
    takes it for a stranger (`PROOF_TIMEOUT`), so no program can hold a start up by its silence. The other way round, a native window refuses the
    Flatpak's daemon as before: it is in no unit of ours.
  - **Crates:** `hmac`, `sha2`, `getrandom` and `zeroize` (the key is wiped from memory after each use), which the other crates use already.
  - **Sources**, read on 2026-12-31 on the `main` of flatpak and of xdg-dbus-proxy: `flatpak-run.c` (`/run/user/%d`, "We always use
    /run/user/UID"), `flatpak-context.c` (`flatpak_context_add_bus_filters`: `--own=<app id>.*`; the exports of
    `xdg-run`), `flatpak-proxy.c` (`get_dbus_method_handler`, `flatpak_proxy_client_update_unique_id_policy`, "The proxy will return the credentials (like pid)
    of the proxy").
  - **Tests:** `crates/ipc/tests/handshake.rs` on a private bus: a stranger with the name, made-up and reflected proofs, a program
    between the two, a replay, a restart, a second daemon, a daemon without it, one that never answers, a deleted key, and that the key is in no
    message. The proxy itself is only in the Flatpak's own test (`packaging/tests/flatpak_checks.py`).
- **The interface in M1** (decided 2026-12-15). Still `Daemon1`: every change since M0 adds
  members, keys and values, which a client reads as `Unknown` when it does not know them. Records
  are `a{sv}` and choices snake-case strings (`crates/ipc/src/types.rs`). Constant properties
  `Version`, `Providers` (`a(ss)`) and `RedirectUri`; methods for any admitted caller:
  `ListAccounts`, `AccountStatus`, `AccountStorage`, `AccountDetails`, `CheckNow`,
  `CheckSecretStore`, `UnlockKeyring`; methods for our own window and CLI only:
  `AccountProblem` (2026-12-22), `BeginSignIn`,
  `CancelSignIn`, `SignInAddress`, `ReauthenticateAccount`, `SetClientId`, `RenameAccount`,
  `SignOut`, `CancelSignOut`, `ReportView`; signals `AccountsChanged()` and `AccountChanged(s)`
  to everyone (names only), `SignInProgress(s, s, a{sv})` and `SignOutProgress(s, s, a{sv})` to
  the connection that started the operation only (a unicast signal, which reaches it without a
  match rule; the client subscribes before it starts). Errors: `NotAllowed`, `UnknownAccount`,
  `UnknownSignIn`, `UnknownSignOut`, `InvalidArgument`, `Busy`, `TooManyAccounts`,
  `TooManySignIns`, `Failed`. The two "too many" errors (2026-12-22) replace a `Busy` the window
  could only tell apart by counting accounts itself; `Busy` now always means that this very
  account is signing in or out already. Where this differs
  from DESIGN §15.8, and why:
  - `Accounts`, `AccountStatus(account)`, `AccountStorage(account)` and `AccountDetails(account)`
    are **methods**, not properties: a property takes no argument, D-Bus gives no caller check or
    error name of ours on `Get`, and a changed property's value reaches every listener (the rule
    above). `ListAccounts` with `AccountsChanged` and `AccountChanged(account)` is DESIGN's
    "invalidation only", by name.
  - `SignOut` returns an operation id and ends in `SignOutProgress(id, "finished", {result,
    reason?, details?})`, with a `waiting_for_keyring` step before: unlocking a keyring waits for
    the user, longer than the 25-second limit of a method call. `CancelSignOut(id)` is DESIGN's
    Cancel while the keyring is asked; it leaves the account as it was.
  - `AccountStatus` carries the account's `email` (for "Sign in as {email}") instead of DESIGN's
    `detail_values`, and nothing of transfers yet (no sync in M1); `AccountDetails` is
    `{client_id, builtin_client_id}` for the client id row; `already_added` names the account in
    `account_id`.
  - `signed_out` has a reason for every cause (2026-12-15, after review): `ended` (Microsoft ended
    the sign-in), `account_mismatch`, `missing` (the store answers but holds no sign-in; never
    written to the file, as it may come back with its keyring), `admin_consent_required`,
    `blocked_by_policy`, `permissions_not_granted` and `client_refused` (Microsoft refuses the
    app registration: a user's own client id deleted, `invalid_client`, `unauthorized_client`,
    or another lasting client error to a refresh).
  - `AccountProblem(account)` (2026-12-22) answers `a{sv}`: `details`, the text behind **Show
    details** (first line "Asya Drive error: {code}"), `organisation`, and `admin_consent_address`
    for `admin_consent_required` only, each left out when there is none. The details of a
    signed-out reason come from the account file, those of a password store state (and of
    `missing`) are made anew each time the store is asked. Own-only, as Microsoft's messages may
    name people and tenants; `AccountChanged` is sent when the answer changes.
  - `ListAccounts` fails with `Failed` like every other call when the core could not start: an
    empty list would say "no accounts".
- **SharePoint libraries on the interface** (1.1.0, decided 2026-12-31; §5 "SharePoint libraries", DESIGN §22). Still
  `Daemon1`. The members and their signatures are in the table of `crates/ipc/src/lib.rs`, the records in
  `types/libraries.rs`: `ListLibraries` for any caller, and for our own programs `LibraryDetails`, `SitesAccess`,
  `BeginPermission`, `FindSites`, `SiteLibraries`, `LookAtAddress`, `LibraryShortcuts`, `AddLibrary`, `StopLibrary`,
  `CancelLibrary`, `TryWritingAgain` and `DismissReadOnly`.
  - **`CancelLibrary` is a member of its own**, not a look at the list and then `StopLibrary`: whoever gives up a setup in
    one place may do so in the moment it is finished in another. The daemon looks and ends in one step, and never ends a
    library that is set up.
  - **A library's id stands wherever an account's does.** Every member that takes `account` takes it, and every signal
    that names an account names a library by it. In the core a library is one more entry of the same kind, so a second set of
    fifty members, or a second argument to each, would say the same thing twice and be forgotten in one place. Ids are
    random and never reused, so one of a library is never taken for an account's.
  - **`ListAccounts` never lists a library.** A window or a command line of 1.0.0 knows accounts alone: it shows them as
    before, and what it gets of a library is an `AccountChanged` with an id it does not know, which it passes over. A
    library in that list would have been an account to it, with a storage and a sign-out that are not there. The other way
    round, a newer client finds no `ListLibraries` at an older daemon, gets `NotSupported` from its own library, and goes
    on without libraries.
  - **What a library does not have, it refuses** with `InvalidArgument`: the calls about the sign-in, the client, the
    storage and the name. There is no error of its own for it: a client knows from `ListLibraries` what is a library before
    it asks, so nobody would ever read it. For the same reason a safety stop does not say that it is "for everyone": every
    one of a library is.
  - **No signal of its own.** `AccountsChanged` says that one of both lists changed. They are in one file and change in
    one write (a sign-out takes the libraries along), and whoever shows one of them shows the other below it, so two signals
    would only make two reads of what is read together.
  - **Not to be reached is no new state.** The state stays `waiting` with the problem `drive_not_found`, which every
    client knows, and the key `out_of_reach` says beside it which of the two it is. So do `waits_for_account` and
    `paused_with_account`, for a library that stands still because of its account.
  - **A question that has no answer is an answer.** `FindSites`, `SiteLibraries`, `LookAtAddress`, `LibraryShortcuts`,
    `SitesAccess` and `AddLibrary` give a `trouble` with its reason (the permission, no sign-in, offline, asked to wait until a
    moment, no answer, replaced by a newer question). A D-Bus error carries one text, and these need codes and values. An error is
    left for a question that was wrong itself.
  - **What goes on is named by our own words.** `next` of a list is a random token the daemon gave this caller, never the
    address Microsoft gave for the next page: the daemon asks only addresses it got itself, with the account's token.
  - **Any or own.** `ListLibraries` has names, as `ListAccounts` has; everything else shows what somebody can open at an organisation,
    or changes something.
- **The folder tree on the interface** (M2, decided 2026-12-22). Signatures in the member table of
  `crates/ipc/src/lib.rs`, records in `types.rs`; still `Daemon1`.

  | Member | Callers | What |
  | --- | --- | --- |
  | `FolderTreeStatus(account)` | any | `complete` (one listing was read whole), `up_to_date`, `reading`, `checked_at`, `problem` with `retry_at`, `notice` with `notice_at`, `revision` |
  | `FolderTreeSummary(account)` | own | folders, files and bytes, and what of them is kept; the number of items that can't be synced |
  | `ListRemoteFolders(account, folder, after_name, after_id, limit)` | own | one level: at most 500 subfolders with what each holds, and `more`; `""` is the top level |
  | `FindRemoteFolder(account, path)` | own | the folder at a path, one name per level: `found`, `not_found`, `not_a_folder`, `ambiguous` |
  | `ListUnusableItems(account, after_id, limit)` | own | items that can't be synced, each with its reason |
  | `Selection(account)`, `SetSelection(account, excluded)` | own | the excluded folders' ids, at most 10,000, replaced as a whole |
  | `DismissTreeNotice(account)` | own | the user has seen the notice |
  | `FolderTreeChanged(account)` | signal to all | the tree, its status or the selection changed |

  - **Any or own.** Names, sizes and the choice of folders describe a person's private files, so
    every call that carries them is own-only, as is what changes anything. The status and the signal
    say how the reading goes and nothing about the drive, so any program of the user may have them,
    like `AccountStatus`. DESIGN §8.8 marked `Selection` "any"; ids of the folders a person leaves
    out are as private as the folders, so it is own.
  - **Bounds.** Every reply is a page or a fixed record; ids, names, path levels and list lengths
    are checked before the core sees them. Paging goes by the last name and id, not by a number, so
    a folder added meanwhile neither repeats nor hides another.
  - **Errors:** `UnknownFolder`, and `TreeNotReady` while nothing of the drive was read. A read that
    meets a long write (on a network disk one holds readers for seconds) answers `Busy`, for the
    client to ask again; the status comes from memory and always answers. After a change of the
    selection while the tree is not settled, which can last hours (offline, the feed's rest),
    `FolderTreeSummary` leaves out what is kept until it can be worked out again.
  - `SetSelection` only stores the choice, at once and with no question: it is for an account without a
    folder. Once there is one, folders are chosen with `ApplySelection` ("Choosing folders" below).
- **The folder tree in M2** (`crates/core`: `tree`, `feed`, `folders`, `databases`; 2026-12-22).
  - **One loop per account** opens the account's state database at once, so the tree can be read
    offline and signed out, and asks Microsoft only through a session whose identity check passed.
    It fetches at the store's cursor and applies each page before it asks for the next; a stop at
    any step (sign-out, sign-in again, shutdown) loses at most a page, which is read again. The
    database's calls run off the runtime's threads.
  - **How often:** every 30 seconds, and at once on `CheckNow`. Graph has no push to a program
    without a public address, and an empty change request is one small call. (Five minutes until 2026-12-30, from the
    time when no folder was synced yet; the first trial with two computers showed that nobody would wait that long.) A throttled answer waits Microsoft's time, whatever
    the user presses; other failures wait one minute, doubling to 30.
  - **Failures.** Only what is wrong with the change feed itself (a refused link, a resync, a page
    refused, a chain without an end) goes to the store's ladder (§6); being offline, throttled or
    answered with a server error never does, so trouble on the way never lists a drive again. When
    the ladder gives up, or the store says the drive asks for a whole listing again and again, the loop
    rests 6 hours and says so (`changes_unreadable`, `listed_too_often`); `CheckNow` ends the rest,
    at most every 5 minutes. Neither showing the account in the window nor signing in again ends it,
    and the time Microsoft gave holds for the account whatever loop it was given to: it is looked at
    before every request. Rests are kept in memory, not across a restart. A `404` for the drive
    is `drive_not_found` and has the account's identity checked; nothing is deleted.
  - **Questions** (2026-12-22). What the drive left out is asked for by id (§6, "Silence is not a
    deletion") by the same loop, once the changes are read to their end: so no page is applied
    meanwhile. At most 2,000 items, four at a time, their answers recorded in one call; then the
    changes are read again, and so on until there are no questions, at most 50 times in a round. An item
    without an answer (a `403`, a server error, an answer that cannot be used) rests alone, 1
    minute doubling to 30; eight in a row are the drive's trouble and end the round, as being
    offline, throttled or signed out does, with the answers there are recorded.
  - **A replaced drive** is written into the account file (`replaced_drives`) with the new one, and its
    tree and excluded folders are removed from the database once that file is written: a daemon
    that starts with the old drive again still needs them. A drive with a folder stays.
  - **Totals** come from the store's outline, worked out in the background once per revision and
    kept. `ListRemoteFolders` waits 0.3 s for them at the most (2026-12-29): in a very large drive, or on
    a slow disk, it answers with the names and without `contents`, and `FolderTreeChanged` follows when the
    sums are there: one signal, however many folders were opened meanwhile. It can overtake the answer, so
    one that comes during the call means: ask again after the answer. When the sums cannot be worked out
    there is none, and the sizes stay unknown until somebody asks again. `FolderTreeSummary` waits for them. While a listing is under way the sums would be of a mixture, so the last ones are shown,
    and none before the first listing is whole or after a start in the middle of a change
    (`contents` is left out). They are Asya Drive's own
    sums of the files it lists, not the folder sizes the provider states.
  - **The database's identity.** The account file keeps the `DatabaseId` last used. A database that
    was `Replaced`, `Lost` or `Exchanged` (§6) is written there as a notice, with its time, before
    anything is read into it, and stays until `DismissTreeNotice`: the excluded folders were in it.
    A database of a newer Asya Drive (`database_newer`) is left alone. One that cannot be opened again
    after damage is shown as `database` and tried again with the doubling wait.
  - **Removing an account** writes the database's deletion into the account file in the same write
    that removes the record; the file is deleted after the loop has let go of it, and again at the
    next start if the daemon stopped in between. A database or
    journal that belongs to no account and is not queued stays, as the account file may have been set
    aside, be lost, or be an older one from a backup, and the right one be put back. It is deleted when no file
    set aside is kept any more, nothing of it was written for 30 days, and it was found without an account
    on a first day and on 30 different days after that (2026-12-29; looked at at the start and once a day;
    the days are in `unknown-databases.json` beside the account file). The days are counted by looks: a clock that
    jumps ahead is one more, and a month in a drawer none. They begin again when the account was known in
    between, while a file set aside is kept, and when the note cannot be read. What is in use, or has its name and
    proves not to be Asya Drive's, stays with its journals. A sign-out
    that is refused takes its mark out of the account file again, and tries until that is written:
    the next start would otherwise finish it.
- **The interface in M3** (syncing, decided 2026-12-22, built 2026-12-29, both ways since the same day). Signatures in the
  member table of `crates/ipc/src/lib.rs`, records in `types/syncing.rs`; still `Daemon1`.

  | Member | Callers | What |
  | --- | --- | --- |
  | `ProposedSyncRoot(account)` | own | a free path for a folder, such as `/home/ada/OneDrive` |
  | `CheckSyncRoot(account, path)` | own | whether a folder can be used, what it holds, the space, and a check token; in a setup that has to be finished again also the drive's folders that are not in it, each with the ids of the folders above it (`absent_folders`) |
  | `FinishSetup(account, check_token, excluded)` | own | makes the checked folder the account's and starts syncing both ways; also after its record was lost |
  | `SyncBothWays(account)` | own | the user agreed that changes here reach the drive, for an account that only downloaded |
  | `LocateSyncRoot(account, path)`, `UseSyncRoot(account, check_token)` | own | finds a moved folder again, or takes another in its place |
  | `DownloadAgain(account)`, `ContinueWithFolder(account, files, more)` | own | a new folder at the old path; go on with one that lost its marker and holds the number of files the user was told |
  | `PrepareAdoptDrive(account)`, `AdoptReplacedDrive(account, drive_token)` | own | sync the folder with the drive that replaced the old one |
  | `AdoptDriveInFolder(account, check_token)` | own | the same in another checked folder, when the account's is not where it was |
  | `SyncRootStatus(account)`, `SyncProgress(account)`, `Activity(account, before, limit)` | any | disk and trash; what is on its way; what was done |
  | `SyncIssues(account)`, `RetrySyncIssues(account, group)` | any | counts of what does not sync, by group, and whether that is known; try it again (`NotSyncing` while nothing syncs the account) |
  | `SyncIssueItems(account, group, section, after_id, limit)`, `DismissSyncIssues(account, group)` | own | the files of a group; its news were seen |
  | `DismissTrashNotices(account, until)` | own | the user has read of the files changed as they went to the trash |
  | `DismissNotices(account, group, until)` | own | the same for any group that is only news |
  | `AnswerDeletedLinks(account, items, answer)` | own | `bring_back` or `trash` for these documents, whose links were deleted here; for how many it was taken: 0 when none of them waits, `NotSyncing` when nobody could take it |
  | `RestoreDocuments(account, items)` | own | takes these documents out of Google's trash; for how many it was taken, and `NotSyncing`, as above; `OnlyDownloads` for an account that changes nothing there |
  | `WebPage(account, item)` | own | the address of a file that does not sync, or of Google's trash without one |
  | `SafetyStops(account)` | any | what waits for a decision, with the answers there are; one that is answered until that is carried out |
  | `SafetyStopFiles(account, stop, offset, limit, sort)`, `ResolveSafetyStop(account, stop, choice)` | own | the files it is about, and the answer |
  | `Pause(account)`, `Resume(account)` | any | stop syncing, over restarts too, and go on |
  | `OpenSyncRoot(account, activation_token)`, `ShowInFolder(account, path, activation_token)` | any | in the file manager |
  | `SyncProgressChanged`, `ActivityChanged`, `SyncIssuesChanged` | signals to all | the account's id only |

  - **Own** is what binds, rebinds or decides about files, and what names files that may be only on
    OneDrive. DESIGN's tables (§5.4, §7.8, §10.5) have the reasons.
  - **Both ways is a word of the user's** (`two_way` in the account file, `SyncRootStatus`). A deletion made
    here then reaches the drive, which nobody may learn afterwards. Only `FinishSetup`, whose question
    says so, and `SyncBothWays` give that word; other folders, drives and restarts keep what there was. A
    file that does not say counts as "no": the account only downloads. When the word is given the
    engine merges both sides first and deletes nothing (§6). There is no call that takes it back.
  - **A safety stop names the side the files disappeared from** (`local` or `remote`) and what can be done:
    `bring_back` or `apply_deletions`; for an account that only downloads `keep_here` in place of the
    first, and for a drive that looks empty `bring_back` alone, once the engine has
    merged both sides since the user agreed to both ways (before that there is no answer but to wait). Any
    other answer is `not_offered`.
    How long the recycle bin keeps things is told for personal accounts (30 days); an organisation sets its
    own number, which the account may not read.
  - **A path from a caller is never used twice.** A check opens the folder and gives a token for what it
    found (file system, inode, birth time); the step that follows takes the token, never a path, and
    answers `changed` with a new check when the folder is another one by then. A token is good for one
    use, for one account, on the connection that asked; a connection has 16 at most, and they end with it.
    `ShowInFolder` takes a path inside the folder and follows no link out of it.
  - **`DismissNotices` and `DismissTrashNotices` take a time**, the newest `since` that was shown, so a file that came after
    the list was read is still told of. The core takes no later time than that of the newest notice it
    has in that group. It holds at once, also while no engine runs; if the daemon ends before an engine knew it, the
    notices are shown once more.
  - **Bounds** are those of the folder tree: pages of 500 at most, ids and texts checked before the core
    sees them. The daemon builds the commands it shows (`flatpak override`, the one for a trash) only
    for a path that needs no quoting inside `'…'`, and never runs them.
- **Choosing folders and changes that wait** (M5, 2026-12-29, written, not built yet). Records in
  `types/selection.rs`; in the core `pending.rs` (the waiting, for any change), `tree/choice.rs` (what a choice
  means in the tree), `syncing/selection.rs` (preview and choice) and `syncing/leaving.rs` (the folders on their
  way out).

  | Member | Callers | What |
  | --- | --- | --- |
  | `PreviewSelection(account, excluded, include, check_token)` | own | what a choice would download and remove, what is new or changed and uploaded first, what stays, whether the account uploads at all (`two_way`), the space, and an `id` for all of that |
  | `ApplySelection(account, excluded, include, grace)` | own | makes the choice after `grace` seconds, 60 at most, or at once for 0; answers a record |
  | `PendingSelection(account)` | own | the choice of this connection that still waits |
  | `HoldPendingChange`, `ReleasePendingChange`, `CommitPendingChange`, `CancelPendingChange` `(change)` | own | the time stands still, goes on, ends now, or the change is dropped |
  | `PendingChangeFinished` | signal to its maker alone | what became of the change |
  | `ListRemoteOthers` | own | what is in a folder of the drive and has no check box, with the reason |

  - **A waiting change belongs to a connection** and lives in memory only. It is dropped when the connection
    ends, the account signs out (also when that fails), the daemon stops or crashes: whoever could have
    pressed Undo is gone. A hold lasts 60 seconds at most, so a window that hangs holds nothing for ever.
  - **Everything is asked again when the time is over.** Folders that were moved on the drive are followed by
    their id, deleted ones passed over; one the drive only did not list is not taken for deleted: the change ends
    as failed, to be made again in a moment. A choice is not made when another connection stored one meanwhile, or
    when a safety stop or a folder problem came up; the change then ends as failed and nothing was written.
  - **The answers "not now" are values, not errors**, since an error on D-Bus carries only a text. Paused,
    offline and signed out are no reason to refuse: the choice is stored and the folders wait, which
    `AccountStatus` says (`folders_leaving`, `leaving_waits_for`).
  - **A folder is leaving as long as the base has an item for it.** So nothing is stored about it, and a restart
    goes on by itself. When it has left, the activity says `removed_here`, with the number of files that stayed.
  - **A preview holds nobody up.** What was synced and what the drive has are read in one state of the
    database, beside the engine and the change feed, which go on writing, and with a connection of the previews'
    own: a big folder holds up neither the account's display nor anybody's setup or choice. A newer preview of the
    same connection and account ends the older one, and so does its Apply; the older one answers `Failed`. A file whose newer version has not come down is counted as one that stays, as the engine
    leaves it here; a new one as one that goes up first, unless the drive cannot hold its name or refused it, or the user may not read it. One whose time alone
    changed is compared by its content, after everything is counted and in the time that is left; without time it
    counts by its time. In an
    account that only downloads everything new or changed stays (`two_way` is false).
  - **The preview's `id`** covers the account, the choice, the places of the folders that go and the files that go
    up or stay, not the bytes, which change with every download. The command line's `--yes` has to name it: agreed to
    unseen, a choice could be about any files.
- **Deciding about conflicts** (M5, 2026-12-29, written, not built yet). Records in `types/conflicts.rs`; in the
  core `syncing/conflicts.rs`. What the engine does with a decision is in §6, "Conflicts".

  | Member | Callers | What |
  | --- | --- | --- |
  | `Conflicts(account, before, limit)` | own | the conflicts that are not reviewed, the newest first, older than the id `before` (0: from the newest): both versions, the generation, what can be kept (`offers`), what is on its way (`under_way`), why the last try did nothing (`trouble`); `next`, how many more there are in the range of this page whose files aren't found (`not_found`), and what a decision waits for (`waits_for`) |
  | `KeepConflictVersion(account, conflict, generation, keep, grace)` | own | keeps only `remote` or `local`, after `grace` seconds as a waiting change; answers a record |
  | `ReviewConflict(account, conflict, grace)` | own | keeps both |
  | `ReviewConflicts(account, conflicts, grace)` | own | the same for all of these, 1 to 10,000 |
  | `ConflictsChanged` | signal to all | the account's id only: ask for the list again |

  - **Nothing is done for a state the user did not see.** The generation is compared when they say so, when the
    grace is over, and by the engine before it touches a file. A difference ends the change as `changed`, and an
    account that only downloads by then as `not_offered`, each with a text; both are answers of the first call too.
  - **A decision is for one database and one folder.** A conflict's key is a number of the state database, and
    another one counts anew. When either is another one after the grace, the change ends as `changed`.
  - **Nor is one marked that was not shown.** The list leaves out a conflict of which a file isn't where it was,
    as when it was moved while the account is paused, and says how many those are. "This one and every older one"
    would have marked them too, and the user would never have heard of them. So the caller of `ReviewConflicts`
    names the conflicts it has shown: that needs no look at the disk, which may hang, and it holds whatever the
    reason was for not showing one. An answer with the number of the unseen would only tell of it afterwards.
  - **Too late is not done.** Both files are looked at off the runtime, one look per folder at a time, for
    10 seconds at most, and without the database's lock. The look claims its caller right before it writes:
    whoever was told `Busy` can rely on it that nothing follows once the disk answers. After the claim only the
    write in the database is waited for.
  - **What is refused changes nothing**, also not an older decision of the same caller that still waits. One that
    is made at once has the older one stand aside meanwhile, and cancels it only when it was made itself; the
    same holds for a choice of folders.
  - **The last word holds.** The changes of an account are made one at a time: an older one that is being made is
    finished before a newer one writes. Waiting for that ends as `Busy` after 10 seconds, with nothing written.
  - **It needs no engine.** Paused, offline and signed out are no reason to refuse: the decision is stored and
    `waits_for` says for what. A safety stop, a folder problem, a replaced drive and a setup refuse it as values;
    keeping both touches no file, so only a setup refuses that.
  - **All** leaves out a conflict of which one version is already on its way to be kept: that word stands. Said of
    that one alone, "both" takes the word back, unless the engine has begun; then it answers `under_way`,
    as does another choice: no file changed, but the word before is being done.
  - `AccountStatus` has the counts, `conflicts` (not reviewed) and `conflicts_reviewed`. They are read from the
    database, so also while paused and after a restart. A conflict whose file the engine has to find again is
    counted, and until then the list says only that there is one more. A decision takes the mark "reviewed" away:
    who wants one version hasn't settled for both, and sees it when that can't be done.
- **Syncing in M3** (`crates/core`: `syncing`; 2026-12-29).
  - **One engine per account with a folder.** It runs only while the folder is bound, the account is
    signed in with its identity checked, not paused, its drive the one the folder was synced with, and
    its record not lost. When one of these ends, the engine is stopped. Whatever changes the folder, the
    drive or the database first holds the account: the engine has ended before anything changes, and none
    starts until the change is through. An engine that does not end within 10 seconds, as on a disk that
    does not answer, makes the call `Busy`; nothing has changed then, and the same check token is good for
    another try. The folders are touched before a call takes its turn, each
    look with a limit of time, and a folder that is still being looked at is not looked at a second time:
    a disk that hangs costs one thread for each folder and not one for each call. So does every other
    call that touches a sync folder. **Such a disk holds up its own account only.** A setup of another
    account goes on when the mount table shows that the two folders are on two disks of this computer, or one on
    such a disk and one on a share (NFS, SMB) of another computer, as no sync folder reaches into another file
    system. Everything else may be a view of the same files, such as mergerfs, an overlay, or a share of this
    computer's own; there the call is `Busy` and says that nobody can tell
    whether the folders overlap. The user can also leave a folder whose disk hangs for one on another
    file system, although its engine has not ended: that one was told to end and knows nothing of the new
    folder, which is bound once it has. The folder of an account that was removed is taken until its engine ended.
  - **The user's word is written first.** A setup writes the folder and the choice of folders into the
    account file as "binding", then marks the folder and binds it in the state database, then writes
    "bound". Each step can be repeated, so a daemon that stopped anywhere in between finishes it at its
    next start; the engine starts only when the last one is written. If the first cannot be written,
    nothing happened.
  - **Folders that are not there** (2026-12-29). When a setup has to be finished again, the record of what was
    left out is lost, and `CheckSyncRoot` names the drive's folders that are not in the chosen folder: the
    topmost ones by their ids, at most 10,000, with `absent_more` when there may be others. Each comes with
    the ids of the folders it is in (`above`, from the top down, without the drive's own), so that the window
    can mark those without reading the tree for each. All ids together have room for 8 MiB, as a tree can be
    deep; what does not fit is left out, and `absent_more` says so. They start
    unchecked in the window; the CLI only says it, as it leaves nothing out that nobody named, and says so too
    when nothing can be told.
    - An unchecked folder is one the user would not get, so nothing is told unless the folder is the account's
      of before (the same folder with its own marker, no copy), was in step with the last choice of folders
      (`in_step` in the account file: `last_sync` is carried over to another folder, this is not, and it goes
      when folders are chosen that come back), the drive's tree is whole and at rest, and at least one of its
      folders is there.
    - A single folder counts as present when it is new on the drive or was changed there since then, with a day
      for clocks that differ, or has no time; when its name is only written otherwise (capitals, composed
      letters, spaces and dots at the ends, another character for a forbidden one); when a link or a file has
      the name, or several folders have it; when its path would be too long; on another disk; in a folder that
      cannot be read; and when it was not reached within three seconds.
    - The time of a folder is at OneDrive the later of the service's and the device's
      (`lastModifiedDateTime`, `fileSystemInfo`), as a folder copied to the drive can bring an old one along. At
      Google it is `modifiedTime`, which a device can set.
    - What slips through: a folder that was renamed or moved on one side only while Asya Drive did not run, or
      deleted here, and at Google one that was copied there with an old time. It is named although
      nobody left it out. Nothing is lost, as it stays on the drive, and the page says that it can be so.
    - Only names are read, and only in folders that are in both places.
  - **Nothing here is deleted by a change of folders.** Signing out, taking another folder or drive, and
    downloading again leave every file where it is; a folder taken anew is merged. That promise is written
    into the folder's record with the user's word (`merge`), so a base of an earlier time, which the state
    database may still have of the very same folder, is never used after it. Only the folder found at
    another place (`LocateSyncRoot`: `Same`) goes on with what is known. A replaced drive is
    bound only to the folder the account had, by its identity on the disk and not by its path: another
    folder there, or the empty one of a disk that is not mounted, is refused. The user can name the folder
    then: it is checked like at a setup and merged (`AdoptDriveInFolder`). `ContinueWithFolder` takes
    the number of files the user was told (`LocateSyncRoot` counts them), and counts again before it writes the
    marker: what disappeared meanwhile would count as deleted by the user, so with another number nothing
    is done and the answer is `changed`, with the new count. The same number is
    no proof that they are the same files: one that is gone and one that came look alike, and the safety limit and the
    recycle bin are behind it. A count ends at 100,000 and says nothing of the files after that, so for
    such a folder nothing is done either unless `more` says that the user was told so and agreed; the CLI
    sends it only for a person at a terminal. A copy of a folder, its marker included, gets a marker of its own. Each pair of
    a folder and a drive has a journal of its own, named by a hash of the marker's number and the drive's
    id, so what an engine began in one is never finished in another, nor for the drive that replaced
    the first. The name follows from the account file, which gets both in one write; a new marker for a
    replaced drive would be on the disk before the file knows of it. The journals of former folders are
    deleted once the new one is bound, the last with the account. Before that the new one takes over what the
    user has still to be told (`carry_over`); a journal that cannot be taken over stays and is tried again
    at the next start. Should the folder be synced with the same drive again before that, the engine finds that journal, and
    knows by the time the folder was bound that it is one of before (`Journal::runs_for`): a download that was cut short
    then is finished in the folder, but its record is not written into the new base, so both sides are compared.
  - **A folder that moved stays the same folder.** `LocateSyncRoot` knows it by its identity on the disk and its
    marker, and the state database then only gets the new path (`Store::move_root`): what is known of its
    files holds, so nothing is merged or transferred again. Anything that differs is bound anew and merged.
  - **An engine is told what came while it started.** Between its start and its being there a change of the
    drive's tree or a wish to look has nobody to go to; it is remembered and told once.
  - **The change feed** has the state database's `feed_turn` around each page, and reads at once when
    the engine asks for it, also from the start of a full listing. The waits Microsoft gave hold for it
    like for everything else. It wakes the engine, which then looks at the whole folder, only when a page
    or an answer brought something, when the tree became settled or stopped being so, and at the end of
    a round the engine asked for. The tree's revision does not tell: every page raises it, an empty one
    too.
  - **What the drive's tree holds back** is told by the engine as well as by the core; it is shown once,
    with its folder and reason. Since when is kept in the account file, so it is news once and not after
    every start. `RetrySyncIssues` has the same least time between two tries as `CheckNow`.
  - **What is never synced** is worked out when the daemon starts: the home folder, the XDG folders, the
    folders on `PATH` of the daemon and of the user's systemd (asked with a limit of 2 seconds), the trash.
    In a Flatpak the `HOST_XDG_*` variables name the user's folders, as `XDG_*` name the app's own.
- **The command line** (`cli/`, `asya-drive-cli`, M2, 2026-12-22) checks the owner of the daemon's name
  exactly as the window does and holds no state. `accounts` and `folders [ACCOUNT] [PATH] [--depth
  N]`, both with `--json`; the account may be left out when there is one. Text escapes names as the
  log does (`crates/log`, `escape`), JSON writes the same characters as `\uXXXX`, which reads back
  unchanged. Notes and errors go to standard error. Exit status: 0 done, 1 failed, 2 usage, 3 the
  daemon cannot be reached or is not ours, 4 no such account or folder, 5 nothing read yet; they
  never change meaning. It asks again after `Busy` for about ten seconds. No shell completions yet.
  - M3 (2026-12-29) adds `setup`, `status`, `issues`, `pause` and `resume`, each with `--json`. `setup`
    shows what it found and asks; without a terminal it needs `--yes`. `--exclude PATH` leaves folders
    out; set up again after its record was lost, it says which folders of the drive are not in the folder.
    `issues --dismiss` ends the notices of files changed as they went to the trash, those it has
    just listed and no later ones; the same for every other group that is only news (`DismissNotices`).
  - `documents` (2026-12-29) shows the Google documents whose links were deleted here and those in Google's
    trash, and answers for all of them or for some (`--only PATH`). Only `--trash` asks; with `--yes` it needs
    the id of the list that was shown (`--list`). `web-page` prints an address.
  - The decisions are here too (2026-12-29), as a machine without a desktop has no window: `review` for a
    safety stop, `locate` for a folder that is gone, moved or another one, `use-new-drive` for a replaced
    drive. Each says what the answer means beside the question. Without a terminal the choice has to be on
    the command line besides `--yes`, and an answer to a safety stop needs its id (`--stop`), so that a
    script can only agree to the files that were looked at. In the same way `locate --same-folder` needs the
    number of files in the folder (`--files`), as what is missing there counts as deleted; a folder with more
    files than are counted takes no `--yes` at all, and is agreed to at a terminal. And `use-new-drive`
    the id of the drive (`--drive`, `DriveAdoption.drive`: a hash with the account's random id in it, so the
    same in every answer and of no use to find the drive). `locate FOLDER` with a replaced drive says that it is
    another drive before the question, and needs `--new-drive` besides `--yes`. `sync-anyway`, `settings` and `quit` are the
    rest of M6; `quit` never starts a daemon to stop it.
  - Accounts are added here too (2026-12-29, `cli/src/signin.rs`): `add [SERVICE]` and `sign-in [ACCOUNT]`. The
    address is always printed, and where a browser on another device ended can be pasted at the prompt,
    never given as an argument, which the shell's history would keep. For Google `add` leads through making
    the client; a script names its file (`--client`), its ID (`--client-id`, with the secret read from the
    input, on a terminal without showing it) or an account that has one (`--client-of`). There is no option
    for the secret: every program can read another's arguments.
  - `add` and `sign-in` take `--device-code` for OneDrive (2026-12-29, not built yet). `BeginDeviceSignIn(provider,
    client_id)` and `ReauthenticateWithDeviceCode(account, client_id)` start it, own-only; nothing in the
    window, the tray or a notification does. The step `device_code` tells the caller alone the checked address,
    the code and until when it is good. The CLI warns that the code is for its user alone, and says for each
    end what to do next: a refused sign-in names the way through the browser. Ctrl+C, or the caller leaving the
    bus, ends the asking for tokens, so a code entered afterwards gives them to nobody.
  - **Libraries** (2026-12-31, `cli/src/libraries.rs`, not built yet). Every command that takes an ACCOUNT takes a library, by its name
    "{site} - {library}" or its id: accounts and libraries are listed as entries of one kind, and two libraries of one name
    have their account's before it. Without a name a command means the only account, never a library, so scripts of 1.0.0
    go on doing what they did. `status` has the libraries below their account, in JSON in a list of their own.
    `sites`, `libraries`, `add-library` and `stop-library` are new. `add-library` adds and sets up in one go, with `setup`'s
    options and its question; when nothing comes of that, the library goes again. With the address of a folder it waits until the
    library is listed and leaves out everything beside that folder. It gives a library up with `CancelLibrary`, so one the
    window set up meanwhile stays.
  - **Printed commands name what they are about by its id** (2026-12-31): for a library always, for an account when there are
    several. Typed as printed, a command never acts on the account in the place of its library, and no name of an account or a site ever
    stands in one: a title such as `$(…)` would run in the shell it is pasted into. `Service::say` in `cli/src/service.rs` alone writes them,
    and a test looks for others. `review`, `conflicts`, `documents` and `free-up` name the drive or library above what they show and in
    their question.
  - **`sign-in --allow sites|uploads`** (2026-12-31) asks for one of the two permissions more, as a machine without a window has no other
    way to it. It is a sign-in like the others, so it is no command of its own.
- **Google accounts in the core** (2026-12-29, written, not built yet; the reasons for the sign-in are in §5, "Google
  sign-in", what the user sees in DESIGN §18). `crates/core/src/provider/` is the one place that knows which
  provider an account is of; the rest asks an `Identity`, a `ClientId`, a `Session` or a `Drive`.
  - **It is one switch.** `Core::new` offers OneDrive only: `Providers` does not name Google, and every call
    about it is refused. `Core::with_google` switches it on, one line in the daemon's `service.rs`, and the
    daemon does so since a Google account also syncs (2026-12-29).
  - **It syncs as an account at OneDrive does**: the same setup, consent to both ways, host, journal and
    decisions, with the engine's `GoogleDrive` in the place of `OneDrive`. An account that was made before
    has no folder yet and goes on from there.
  - **An answer about documents names them.** `IssueItem::item` is the id on the drive, and
    `AnswerDeletedLinks` and `RestoreDocuments` take the ids the user saw, 10,000 at most. The engine takes them
    only for those it asks about at that moment, so an answer reaches no document that came later. Without an
    engine (paused, signed out, a setup to finish) and while the folder can't be used nobody can say what waits,
    so they answer with `NotSyncing`, and never with 0. The same holds while the engine can't read its journal.
    `RetrySyncIssues` does the same without an engine.
  - **"Not known" is never 0** (2026-12-29). An engine has the issues of its journal in its first view (§6,
    "The first view has them"). Before one has run since the daemon started, and while its journal can't be
    read, `SyncIssues` says `known: false`, and `files_to_fix`, `files_to_review` and `files_waiting` are
    absent; the command line says that it isn't known. What an engine told of stays known after it ended, as
    when the account is paused.
  - **A safety stop is what an account shows from the engine's first view on**, before "Offline" and every
    other state but a problem with the folder or the state database, which would keep an answer from being
    carried out. It has the same number after a restart, and `settings.json` keeps the number that was told
    last, so the desktop shows it once. An answer takes that number out: it is only in memory, so should a
    restart of the daemon or only of the engine lose it, the question is told again.
  - **An answered stop asks nobody** (2026-12-29). The engine keeps it until the answer is carried out, which
    can take as long as the drive can't be reached. `SafetyStops` gives it with `answered` and without
    choices, so that a window that shows it can say so; the account's state, the tray and the notifications
    are those of an account without a stop. Folders and versions can be chosen meanwhile, and wait for
    `stop_answer` where nothing else holds them. After "apply deletions" on the drive, files in a folder that
    is left out meanwhile stay on the drive, as a folder that is left out always does. A second answer gets
    `Changed`: the first one holds.
  - **Without a drive there is no stop yet.** When the daemon starts offline, the
    account reads "Offline" until the drive is reached: no engine starts before the provider has confirmed
    whose sign-in the password store holds, so that nothing is ever synced with somebody else's.
  - **What the tree and the engine both tell of is one item**, known by its id and group: the place is the
    tree's, the reason the engine's, which knows what is wrong with a name (`slash`, `same_name` with the
    number, …). What others only share with the account is told of nowhere.
  - **`WebPage` gives an address, it opens nothing**, as `GooglePage` does. It is built from the id of an item
    that is told of now, checked as Google's ids are, and never from a link that Google sent. Where the name
    is the matter it is the folder's.
  - **Six groups of "To fix" are no files that can't sync** (2026-12-29; `link_deleted`, `link_in_trash`,
    `left_drive`, `overtaken`, `took_along`, `changed_in_trash`): they ask for an answer or tell what
    happened, and nothing in them waits to sync. The account's status counts them in `files_to_review`,
    never in `files_to_fix`, and each has a notification of its own, once for the newest file in it, over
    restarts too (`settings.json`), when the count has stood still for a minute. The four that only tell what
    happened come at most once a day, as files can join for hours; the two that ask (`link_deleted`,
    `link_in_trash`) each time.
  - **Members,** all own-only: `ReadClientFile(h)` and `CheckClient(s, h)` take the client, its secret only
    ever through the descriptor; `UseClientOf(account)` takes the one an account has. Each answers with the id
    of a draft, which the daemon keeps in memory for that connection alone, at most eight, until a
    sign-in with it succeeded (it stays after a failure, for another try), it is dropped (`DropClient`) or its
    caller leaves the bus.
    `BeginSignInWithClient(provider, draft)` and `SetClient(account, draft)` start a sign-in;
    `SubmitSignInAddress(id, address)` goes on with a pasted address, at Microsoft too;
    `GooglePage(account, draft, page)` gives the address of a page, built from fixed parts and a project's id
    that has the form of one. The descriptor of the file has to be a regular file; of a pipe the daemon
    reads at most 1 KiB, for at most five seconds.
  - **Another secret for the same client** is tried with the saved sign-in before anything is stored. Google
    takes it: it is saved, and the attempt ends in `saved`. Google says that the sign-in itself has ended: the
    secret is right, so it is saved and the browser opens. Any other answer, or none, changes nothing.
  - **The Google Drive API can be off.** The sign-in is good then, so the account is added without a
    drive, with the problem `api_not_enabled`, and looked at again every 20 seconds while a window shows it,
    else as seldom as after any failure. Until its drive is known, its folders and a sync folder are refused.
  - **A change of client cut short** needs no trying: the item in the password store names its client, so
    nothing is ever sent as another client than the one a token was given to. The account goes on with the
    client the item is of; so does **Sign in again** when it is signed out, and another account that takes its
    client over.
  - **An account whose provider is off** (an older daemon, or one without `Core::with_google`) stays in the file
    and in the password store as it is. It says `provider_not_offered`, and nothing is read or sent.
  - The account file (format 5) has the client's id, the project's id and when the sign-in began and will end.
    It never has the secret.
- **The daemon's life on the desktop** (M6, 2026-12-29, `crates/core/src/life/`, on `crates/desktop`, §8).
  The window and the CLI only show and change it; records in `crates/ipc/src/types/life.rs`.
  - Members: `Settings`, `SetStartAtLogin`, `SetShowTray`, `SetAppearance`, `SetPauseOnMetered`,
    `SyncAnyway` for any program of the user; `TakeRequestedPage` and `Quit` own-only. Signals:
    `SettingsChanged`, `PageRequested`, `Quitting`. The state `metered`, and `metered_files` and
    `metered_bytes` in `SyncProgress`.
  - The settings are in `settings.json` beside the account file, written the same way. A file of a newer
    version is left alone, and the usual settings hold; one that cannot be read never keeps the daemon
    from starting.
  - Each part is a task that runs only where the desktop has what it needs. Without a session bus, a tray, a
    notification server, `NetworkManager` or logind that part is absent, and syncing is the same.
  - **Start at login** is turned on once, with the first account that has a folder, and never again by
    itself: not after the user said on or off, and not when the settings could not be read, as they may have
    said it there. Changes of systemd's unit take turns and only the last wish is carried out; the portal
    may ask the user for minutes, so there a new request does not wait for an open one. A request nobody heard an answer to leaves `on` absent, "not known", over
    restarts too and never a certain "off", until the desktop says what it is.
  - **Notifications**: what needs the user has to stand for five seconds first (files to fix: a minute),
    is told once, is replaced in place while it is on the screen and taken away when it is settled. What the
    window shows already is not told. Pressing one stores a page, `PageRequested` tells an open window, and a
    window that starts asks with `TakeRequestedPage`; it is given once, and dropped when no window came up. While there is no page for conflicts
    their notification opens the activity.
  - **Metered**: files over 10 MB wait (`Settings::large_files_wait` of the engine, §6). `SyncAnyway` holds
    for one account until everything is in step, or the network is not known to be metered any more. Going
    from one metered network straight to another is not noticed: neither `NetworkManager`'s state nor the
    portal says which network it speaks of.
  - **Network and sleep**: a network that is back, and a computer that wakes up, have every account ask its
    drive at once. "Offline" is a hint: it never keeps anything from trying.
  - **Quit** answers first; the daemon stops after `Quitting` was sent, with success, so that systemd does
    not start it again. The next call to its name does. A window that is open closes then and still saves the
    name being typed and a choice that waits, so the daemon answers until every connection that sent `ReportView`
    has left, 3 seconds at most (2026-12-31; before, a name could be lost when quitting from the tray).
  - **Save diagnostics** (2026-12-29; `crates/core/src/diagnostics/`, §10 "Diagnostics"): `PrepareDiagnostics`
    gives the texts of the report, `SaveDiagnostics` writes the archive of those very texts into the descriptor
    of the file the user chose, which has to be a regular file. A report belongs to the connection that
    prepared it: its last two are kept, eight in all, until it leaves the bus.
- **A new version** (2026-12-30; DESIGN §21; `crates/core/src/new_version.rs`, `crates/ipc/src/types/version.rs`).
  - `CheckNewVersion` (own) sends one `GET` to GitHub's "latest release" of the project, and nothing else ever
    does: no timer, no start, no other call. It says `User-Agent: asya-drive`, no version, no cookie, no token,
    with the client of `crates/auth` (its TLS, no redirect followed). 15 seconds and 1 MB are the limits; another
    call joins the one that is open, and `CancelNewVersion` or the daemon's end answers all of them at once.
  - Of the answer only the tag (`v` and a version by Semantic Versioning, at most 64 bytes) and the date are read;
    anything else is `failed`, with a sentence of ours: what GitHub sent is neither shown nor logged. `details` is
    untrusted plain text all the same, as a TLS error can name what stands in a certificate. No address is
    taken from it; `release_page` makes the one of the page for the window and the CLI.
    The parser has a fuzz target (`crates/core/fuzz`, `newest_release`): any bytes, and only what has the shape of
    a version or a date gets through.
  - The request is always sent, as the user asked for it and the desktop can be wrong about the network. What the
    desktop says only names a failure: with "no network", a connection that fails and the time limit are `offline`.
    Without its word, a network that cannot be reached and a name that cannot be found are `offline`; a refused
    connection, TLS and the time limit are `failed`.
  - A check does not wait for the core's start. It goes on when its caller leaves, 15 seconds at the most, and once
    the daemon stops, a new one is answered `cancelled` and sends nothing.
  - `InstallKind` and `ReleasedAt` are built in: each package gives `packaging/build-programs.sh`
    `ASYA_DRIVE_INSTALL_KIND`, and the script takes `ASYA_DRIVE_RELEASED` from the version's heading in
    `CHANGELOG.md`. Without them it is a build from source without a day. `ReleasedAt` is noon in UTC, the same
    day nearly everywhere, and 0 for "none", as a D-Bus property cannot be absent.
- **How the daemon checks its callers** (built with M1, 2026-12-15; `crates/ipc`,
  `CallerPolicy`). Each method call is judged before its arguments are used (zbus decodes them
  as it dispatches; the method reads none before the check, and they are bounded by the bus's
  message limit): a call without a sender (a peer-to-peer connection) is refused; then `GetConnectionCredentials` from the bus:
  the caller's uid must be the daemon's, its security label the daemon's own (read once from the
  bus; any difference, a label on one side only included, is refused, so a `snap.*` AppArmor
  profile or another SELinux domain is out), and a `ProcessFD` is required. From the pidfd, in
  `spawn_blocking`: the pid (`/proc/self/fdinfo`), the caller's pid, mount and user namespaces
  (`/proc/<pid>/ns/*`, compared with the daemon's own), the absence of `/proc/<pid>/root/.flatpak-info`
  and the executable (`/proc/<pid>/exe`, not ending in " (deleted)"); then the pidfd's pid is read
  again, and a process gone in between is refused. Any read that fails refuses the call, so a
  caller that made itself non-dumpable (its `/proc` entries unreadable) cannot call at all; the
  window and the CLI therefore stay dumpable (only the daemon turns dumping off, §12). A caller
  in another namespace is told to run it on the host. A caller that passes is "ours" when its
  executable is `asya-drive` or `asya-drive-cli` in the daemon's own folder (`/proc/self/exe`'s
  folder), and "another program of the user" otherwise, which may make only the "any" calls.
  Refusals are logged with the caller's unique name, never its arguments: the first of each
  caller at info, later ones at debug (the daemon remembers up to 4,096 refused names, then starts
  again), and at most ten at info in ten minutes for all callers together (2026-12-22): a program
  that connects anew for every call has a new name each time, and must not fill the journal
  either. Reading the properties
  (`Version`, `RedirectUri`, `Providers`) is not checked: they are constants of the installed
  program, the same for every caller. A caller that leaves the bus while its call starts a
  sign-in or reports a view is found out when the call returns (`NameHasOwner`, answered in order
  with the bus's own `NameOwnerChanged`), and what the call started is cancelled at once, as for
  a caller that leaves later. Tests run the
  rule against a real bus, the test binary standing for our program and a hard-linked copy of it
  for another; the namespace rule was checked by hand with `unshare` (user, and user with pid
  namespaces: both refused with the message), since CI's containers cannot make namespaces.
- **The tray's menu takes any caller, Quit included** (2026-12-22). The menu is drawn by the
  desktop's panel, any program that speaks the tray's protocol, so there is no executable to check,
  and which program owns the watcher's name says nothing: it is not always the one that draws. What
  another program gains is little: it can open the window or a sync folder, pause, resume and quit,
  the last of which any unsandboxed program of the user can do with a signal. None of them signs
  out, deletes, or tells anything about files, and the user sees that Asya Drive stopped. The tray is
  on a bus connection of its own (§8), which serves nothing else; the daemon's own `Quit` stays
  for the window and the CLI only.
- **The core in M1** (`crates/core`, decided 2026-12-15). The daemon claims its name first and
  only then starts the core, so a second daemon that finds the name taken has read and written
  nothing; calls that come in between wait for the start. It stops the core (five seconds at
  most) before it gives the name up.
  - **The account file**, `$XDG_STATE_HOME/asya-drive/accounts.json` (`~/.local/state/asya-drive/`),
    beside the window's `window.toml`: what the daemon keeps of each account between runs, never a
    token. JSON (`"version": 6`, and `7` while there is a SharePoint library), because it is a handful of records written whole; what is on the
    drives is in the state databases (§6), one per account and one per library. What each version added is listed in
    `crates/core/src/file.rs` ("Formats"); versions 1 to 3 are told here, folders came with 4, Google's accounts with 5, files on demand
    with 6, and libraries (§5, "SharePoint libraries") with 7. Per account: a random 128-bit id (never reused), the provider, the name, the
    canonical identity (§5), the client id, why it is signed out (the reasons above but
    `missing`) with the details Microsoft gave, the last storage figure with its time; and the
    queue of sign-ins to delete from the password store. An account and a queue entry also carry
    the password store's prompts that may still save a sign-in for it (**Signing out** below).
    Version 2 (2026-12-22) added the details, the prompts and a list of client ids (below); a
    version 1 file is converted as it is read (no details, no prompts). Version 3 (2026-12-22, M2)
    added each account's `database_id`, `tree_notice` and `replaced_drives` and the queue `pending_database_deletions`
    ("The folder tree in M2" below); a version 2 file is read as it is. The details of every
    error, kept or only shown, are tidied where they are built (`crates/core/src/details.rs`,
    2026-12-22), as Microsoft's message in them is text from outside: control characters and those
    that hide themselves or turn the direction of text are taken out (line breaks stay); the
    secrets the daemon holds at that moment are replaced by "[removed]" wherever they appear whole
    (a sign-in's `state` and tokens; for an account's check its refresh token, the newest one it
    rotated to, and the access token), and so is every unbroken run that looks like one, 64 or
    more characters a token could be made of or 43 or more of the base64url alphabet, the length
    of our `state` and PKCE verifier (Microsoft's ids are 36 characters); and they are cut to 4
    KiB. The authorisation code and the verifier never leave `crates/onedrive`, so the daemon
    cannot compare them: a code shorter than those runs would not be recognised. The folder is made 0700 and must be ours and not a link; the file is
    0600, at most 16 MiB, opened without following links and without blocking (a FIFO in its
    place is refused, not waited on), and written atomically (a new file in the same folder with
    `O_EXCL`, synced, renamed over the old one, the folder synced; a test kills a writer at
    random moments and finds a whole file every time). Every new field or value raises `version`,
    so a file with something this build does not know was not written by Asya Drive:
    unknown fields are refused, not carried along (2026-12-15, after review). A file that cannot
    be read (not JSON, an unknown field at the top, more than 1,000 accounts) is moved aside
    (`accounts.json.set-aside-<time>`) and the daemon starts without accounts; when only some
    records break a rule (unreadable, an unknown field, a duplicate or malformed id, an unknown
    provider), they are dropped and the original is kept under that name too before the cleaned
    file replaces it. The sign-in of a dropped record is left in the password store, never
    queued for deletion: the record may be a newer Asya Drive's. Of the files set aside
    (2026-12-22) the newest five are kept, each for 30 days at most, as they hold the accounts'
    e-mail addresses (looked at when the daemon starts and once a day; one dated in the future by a
    wrong clock counts from when it is first seen), a file whose very bytes are kept already is not kept
    twice (a daemon that stops before it writes the cleaned file would add one at every start),
    and when the original cannot be kept, as a copy or, on a full disk, as a second name for it,
    the daemon does not start: it never overwrites a file it could not read. It does not start
    either when, after setting the original aside, it cannot write the cleaned file. An older
    format and a change cut short lose nothing by not being written (the next start does them
    again), so on a full disk the daemon logs that and goes on (2026-12-22). The deletion queue
    takes no new **Remove anyway** at 10,000 entries (2026-12-22; before, it gave up the oldest,
    whose sign-in then stayed in the store with nothing that remembered it): that sign-out ends
    in `failed` and changes nothing, and `BeginSignIn` for a new account answers `Failed`. What
    is queued without asking (an addition cut short, a sign-out that found nothing) has room
    above that. A file of a newer version stops the daemon with exit status 4, which the unit
    does not restart, and is left alone. The parser is total and has a fuzz target
    (`crates/core/fuzz`, `account_file`): any bytes, and whatever it reads reads back as itself
    once written again; the largest file allowed reads in well under a second (a test).
  - **Changes cut short.** An account being added is written with `"pending": "adding"` before
    its token is stored and loses the mark after; one being signed out is marked `signing_out`
    before its token is deleted. At start a marked record is dropped and its token queued for
    deletion, so a crash never leaves half an account or one the user removed. A change of client
    id writes the new id with the old one among `other_client_ids` before the new token is stored;
    if the daemon stops in between, or the store is cut short (cancelled, no answer), the stored
    token may be for either. The ids stay known as long as a prompt of the store's that was left open may
    still be accepted and put such a sign-in in the place of a newer one (2026-12-29). A list (2026-12-22), because a second change may be cut short before
    the first is settled, and the token may then be for any of the three; at 16 a further change
    is refused. The next check tries the current id and, when Microsoft's answer stops the session
    (any of the reasons above but another account's sign-in), each of the others, and keeps the
    one that works; when none does, the account keeps the id it had and the answer that one got.
  - **Each account's task** loads its token, builds its session and checks the account: it renews
    the access token when due, then reads the identity and compares it with the stored one before
    anything else (§5, §12); another account's tokens sign it out with `account_mismatch`, kept
    in the file, and nothing of them is used or stored; the same person with a new drive is
    taken, and logged (no folder exists in M1); then the storage (DESIGN §5.5: at start, every 30
    minutes, after a sign-in, when the window starts showing the account and the figure is older
    than five minutes, and on `CheckNow`). Every answer that stops the session (the session's own
    rule: `sign_in_again`, another account, admin consent, a policy, a missing permission, any
    other OAuth client error to a refresh) signs the account out with its reason, kept in the
    file, and drops the session: nothing more is asked of Microsoft until the user signs in again
    (2026-12-15, after review). Failures wait one minute, doubling to 30; a throttled answer waits
    Microsoft's time, never less than that doubling wait. `CheckNow` and `ReportView` go through
    one gate (2026-12-22; `ReportView` had none): together they wake the task at most once in 30
    seconds, counted from the last check and from the last wake-up, whatever the account's
    state, and never before the time a throttled answer gave. A refresh token Microsoft rotates
    is stored by the account's writer, and only once that session's identity check passed: a
    personal account's ID token cannot name the account, so until then the token is held in
    memory, and dropped when the check fails (2026-12-15). The newest only, one store at a time
    per account (a lock per account shared with sign-in, sign-out and the deletion queue),
    waiting for an unlock when the keyring is locked; signing out or signing in again stops the
    writer first, an account being added or signed out starts no task, and the writer checks
    under the account's lock that the account is not being signed out, which the sign-out holds
    until the record is gone: no old token is written after a new one or after a deletion. A
    check cut short by the end of its task no longer reads as running (`checking`, 2026-12-22).
  - **Background work never prompts** (2026-12-15, after review). The account's task waits for a
    locked keyring instead of unlocking it; the writer and the deletion queue store and delete
    with `SecretStore::store_without_prompt` and `delete_without_prompt`, which hand a prompt the
    store asks for back to it unshown (`Prompt.Dismiss` before `Prompt.Prompt`). The account then
    reads "keyring locked", and the work waits for the user's next own dealing with the store
    (**Unlock** in the window, a sign-in or sign-out that reached it); only then is the prompt
    shown, once. Whatever the user starts with the store meanwhile (a sign-in, a sign-out, an
    unlock) makes the background work let go of a prompt it has open first, and none opens until
    that is done (2026-12-22): one prompt is waited for at a time, and the user must never wait
    behind one they did not ask for. A store that shows no keyring, no default one or does not answer is watched for
    changes (its signals, a service starting, quitting or replaced) and tried again at once,
    with the doubling wait as a bound. Since 2026-12-22 one watch runs as long as the core
    (`SecretStore::watch`), and each try notes where it stood before it asks the store, so a
    change that comes between the answer and the wait is not missed; an account whose sign-in is
    `missing` waits for changes in the same way, and is searched once more after the store said
    its keyring is open, as it may have opened just after the first search; and a store that
    answers "locked" while it says it is unlocked is asked again after the doubling wait, never
    in a loop.
  - **Signing in** follows DESIGN §7.3: the store is made ready before any browser opens (unlock,
    or create the keyring); the browser is opened through the portal and, when none opens, the
    address waits for **Copy sign-in address**; the identity is read; a new account already added
    is refused, and a sign-in again must be the same account (§5). Four sign-ins at most run at
    once, one per account; each is bound to the connection that started it, which alone sees its
    progress and address, and is cancelled when that connection leaves the bus.
  - **Signing out** deletes the token, then the record (`refuse`), or removes the record at once
    and queues the deletion (`defer`, **Remove anyway**). A deletion that finds nothing while the
    store shows no keyring at all is not taken for done (2026-12-15, after review): the keyring
    holding the sign-in may be closed (KeePassXC with its database closed, a GNOME keyring file
    that is not there), so `SecretStore::read` and `delete` answer `NoKeyring` then, the sign-out
    asks the store to open a keyring as it does to unlock one (`waiting_for_keyring`), and a
    queued deletion stays queued. Should the user create a new keyring at that prompt instead,
    a sign-in kept in a keyring the store no longer opens cannot be reached by any program; it
    stays there. A deletion that finds nothing while the default keyring is open is no proof
    either (2026-12-22): the sign-in may be in another keyring that is closed (KeePassXC with a
    second database open, a KWallet wallet), and the store does not say so. The account is then
    removed as asked, the result is `ok`, and the sign-in joins the queue. The user is not told: there
    is nothing for them to do, and most often the sign-in is simply gone.
    **When an entry ends** (2026-12-22): only when its sign-in was found and deleted while no
    prompt could save another. Age ends none. Microsoft's table of 90 days covers its
    organisations' accounts and has no row for personal ones
    (<https://learn.microsoft.com/entra/identity-platform/refresh-tokens#token-lifetime>), and its
    page for apps like this one says their refresh tokens have no specified lifetime
    (<https://learn.microsoft.com/entra/identity-platform/v2-oauth2-auth-code-flow>), so no time
    makes a hidden sign-in harmless; a limit of our own would lose track of one that works, and
    would depend on the computer's clock. An entry kept for good costs a line in the file and a
    search now and then, and the queue is bounded.
    **Prompts left open** (2026-12-22): Asya Drive never closes a prompt the store showed (§8), so one
    left behind by a cancelled sign-in again, by the sign-out itself, by a rotated sign-in or by the
    daemon stopping can still be accepted, and the store then saves the sign-in after the account
    was signed out. So each prompt to save a sign-in is counted on the account, by the bus's id and
    the store's unique name there, and written to the file before it is shown; it is taken off when
    the store says it was answered. A sign-out with one left queues the sign-in even when it found
    and deleted one, and the entry outlives its deletions until the store that showed the prompt
    has left the bus, at the latest at the end of the session; the next sign-in found then ends
    it. An account being added needs none of this: the first sign-in found is its only one. The queue lives in the account file and is
    worked through whenever the store answers (at start, after an unlock, when a keyring or a
    Secret Service appears, when an entry is added), without ever prompting by itself. Every pass
    tries every entry (2026-12-22), so one that cannot be deleted holds up no other; a prompt left
    open is let go of when an entry is added or the user starts something with the store. Nothing is revoked at Microsoft: a public client has no
    per-app revocation, and revoking the user's sessions would sign them out everywhere.
- **Threads:** the daemon is a Tokio runtime. In the window, Qt's main thread draws; a Tokio thread
  holds the D-Bus proxy and delivers its signals to the Qt thread with `qt_thread().queue`.

## 5. Providers

Every provider implements one `Remote` trait: list a folder, get changes since a cursor, download
(ranged), upload (simple and resumable), create folder, move/rename, trash, and report its hash type
and quota. The engine knows nothing provider-specific.

**OneDrive (phase 1), through Microsoft Graph**
- Sign-in: Microsoft identity platform v2, authority `common` (personal, work and school accounts),
  authorisation code with PKCE as a public client (no client secret), the system browser and a
  loopback redirect. The refresh token goes to the Secret Service (§8).
  - PKCE with `S256` and a fresh `state`, compared before the code is used.
  - The listener binds loopback only (never `0.0.0.0` or `::`) on a random port, accepts one matching
    request, then closes; it times out. Matching means a `GET` on the exact redirect path with
    the exact `state`; anything else, an error reply included, is ignored without ending the
    attempt. The sign-in address is put on the clipboard only on request and marked secret for
    clipboard managers. The redirect is registered as `http://localhost` (2026-12-15),
    `http://127.0.0.1` (RFC 8252 §8.3) is added if Entra accepts it, and the listener binds only
    loopback addresses: `127.0.0.1`, and `::1` too while the address is `localhost`. The reply page is static, loads nothing, and shows any error text escaped.
  - **What the loopback redirect cannot prevent** (2026-12-15, after review). Any local program can
    connect to the listener, and one that learns the `state` (it is in the sign-in address, which
    a program of the same user can read: the browser's command line, the clipboard on request)
    can send its own authorisation code first; RFC 8252 §8.3 accepts this residual risk for
    native apps. PKCE stops it from using *our* code, but not from making us redeem *its* code,
    which signs us in to the attacker's account, not to the user's. Its consequence would be the
    user's files uploaded to someone else's OneDrive. So: **no file is uploaded for an account
    before the user has seen and confirmed "Signed in as {email}"** in the folder step (DESIGN
    §7.4), which is mandatory. The daemon enforces the order (2026-12-29): an account has no folder, and so syncs
    nothing, before `FinishSetup`, and nothing goes up before the user's word is in the account file
    (`two_way`), which only `FinishSetup` and `SyncBothWays` write; a file that doesn't say counts as "no".
    Both are for our own programs alone (§4), and each shows the address before it asks: the window in
    the folder step, the CLI as the first line and in the question itself, also in every other command that
    has a folder synced (`locate`, `use-new-drive`, `choose`); with `--yes` it is still printed before
    anything is set up, beside JSON on the error output. The daemon cannot know that a program showed the
    address, or that somebody read it: that is the window's and the CLI's part, and with `--yes` nobody
    confirms it. So a script names whom it means: `--as ADDRESS`, which these commands take, refuses an account
    that is signed in as anybody else before anything is looked at. The word stays good afterwards because the account cannot become somebody
    else's: a sign-in as another one is refused, and another drive of the same person is asked about.
  - Without a browser on the machine (the CLI): first a flow that keeps PKCE (the CLI prints the
    sign-in address, the user signs in on another device and pastes the final redirect address
    back), then the device code flow. Device codes are what phishing campaigns abuse and many
    tenants block them, so the CLI only starts one itself and prints the verification address only
    after checking that it is one of Microsoft's known ones (§4, "The command line": `--device-code`).
  - Authorisation codes, verifiers and tokens are never logged.
  - When an organisation requires administrator consent, the request the user can copy holds an
    address the daemon builds from fixed parts (`https://login.microsoftonline.com/{tenant}/adminconsent?client_id={id}`,
    both validated GUIDs), never one taken from Microsoft's error text; the organisation's name
    comes only from a structured field.
  - **Signing in again is for the same account** (2026-12-15): after a sign-out by Microsoft, a
    changed client id or any re-authentication, the daemon compares the new identity (the Graph
    `/me` user id and, for work and school accounts, the tenant id, plus the `/me/drive` id and
    `driveType`; one canonical form, stored at the first sign-in) with the stored one. The other
    account's tokens are discarded and zeroised, never stored. A different account is
    refused and the old sign-in kept: a folder bound to one drive must never be compared with
    another drive, whose items would all look deleted.
  Scopes: `offline_access`, `User.Read`, `Files.ReadWrite.All` (own files and files shared with
  you). Looking for SharePoint sites needs `Sites.Read.All` as well, which many organisations reserve
  for administrator approval, so it is asked for only when the user looks for one ("SharePoint libraries" below).
- Changes: `GET /drives/{drive-id}/root/delta`, keeping the delta link per account. Personal and
  work drives differ in details (deleted items, what a delta page carries); both are tested.
  "Reading the drive" below has the decisions.
- Uploads: an **upload session** for every file that is not empty (parts a multiple of 320 KiB),
  resumed after a restart; "Writing to the drive" below says why small ones too. An upload session's `uploadUrl` and a download URL are
  pre-authenticated, so they are secrets: never logged; `uploadUrl` is kept only in the state
  database and deleted when the session ends; download URLs are never stored.
- Hash: **QuickXorHash** (`hashes.quickXorHash`), the only hash Microsoft guarantees on both
  personal and work or school drives (Graph's `hashes` resource; `sha256Hash` "isn't supported",
  `sha1Hash` and `crc32Hash` only "if available"). Even it is documented "if available": a file
  without one has an unknown hash, never a matching or a different one. Implemented in
  `onedrive/` (`QuickXorHasher`, `QuickXorHash`, 2026-12-15). Microsoft defines it on the
  QuickXorHash snippet page on learn.microsoft.com, by pseudo-code and a reference C#; the two
  agree (the pseudo-code's block read as a 160-bit number, its length bytes landing where the
  C# puts them), and where the prose is loose the C# decides: byte `k` of the content XORed
  into a 160-bit vector at bit `11·k mod 160`, wrapping; the length as 64-bit little-endian
  XORed into the last 8 bytes; the 20 bytes in standard base64 with padding. Because bytes 160
  apart land on the same bits, ours folds the content into 160 one-byte columns as it streams
  (wide XORs the compiler vectorises, no `unsafe`) and places the columns once at the end, so
  any split of the content gives the same hash. A file is read through a 128 KiB buffer; the
  call blocks, so async callers run it off the runtime's threads. Microsoft publishes no test
  vectors, so it is checked against a port of Microsoft's C#, a naive bit-by-bit
  implementation from the definition, the published vectors of rclone's Go port of Microsoft's
  C# (used against OneDrive since 2018), vectors of our own past 4 GiB, property tests and a
  fuzz target. The port and rclone's vectors are MIT-licensed test material, never installed
  (`packaging/README.md`). Hashes are compared as bytes; only Graph's canonical text parses.
- Throttling: obey `Retry-After` on `429`/`503`; back off, never hammer.
- No push (webhooks need a public server); delta is polled, faster while local changes are pending.

**Google Drive, Drive API v3** (`crates/gdrive`; written 2026-12-29 from Google's pages as read that
day; G2 and G3 in ROADMAP).
- **The drive** is My Drive, known by the id of its root folder. Shared drives and what others share
  without its being added to My Drive are left out: such items are `Outside`, with the reason, and
  never look deleted.
- **First listing and changes are one sequence.** A change log token
  ([`changes.getStartPageToken`](https://developers.google.com/workspace/drive/api/reference/rest/v3/changes/getStartPageToken))
  is taken before the first page of
  [`files.list`](https://developers.google.com/workspace/drive/api/reference/rest/v3/files/list), and
  the changes since it ([`changes.list`](https://developers.google.com/workspace/drive/api/reference/rest/v3/changes/list))
  follow the last page; only their end completes the sequence. The cursor stored between pages
  carries both tokens. A listing's page tokens last hours and the log's
  [do not expire](https://developers.google.com/workspace/drive/api/guides/manage-changes), but either
  refused (`400`, `404`, `410`) means a new full listing, never an empty drive; so does a damaged
  cursor. `incompleteSearch` refuses the page. An item that is known and not listed is asked for by
  its id: Google says that results may differ while items come and go.
- **Gone** needs `404` with the reason `notFound`, then the root read and found to be ours, then the
  same `404` again. It means deleted for good *or* no longer shared:
  [Google has one answer for both](https://developers.google.com/workspace/drive/api/guides/about-changes).
  The trash is told apart (`trashed`, and `explicitlyTrashed` for the item itself).
- **What Google allows and Linux does not** is reported as a type, never repaired silently: several
  items of one name in a folder, names with `/` and other names Linux refuses, old items in
  several folders (one item, so it is never moved or trashed from one of them), files that may not
  be fetched (no permission, taken for malware, fetched too often). `acknowledgeAbuse` is never sent.
- **Google Docs, Sheets and Slides** and every other type of Google's own have no file content: they
  appear as small link files that open in the browser. A file encrypted on the client is treated the
  same. **A link file is a small HTML page** (changed 2026-12-29; it was a `.desktop` entry of
  `Type=Link`): GNOME Files does nothing of its own for `.desktop` files (`nautilus-mime-actions.c`) and
  hands them to whatever opens their type, usually a text editor, while KDE opens them in the browser.
  An HTML file opens in the browser on both, also on a computer without Asya Drive.
  - **The page** goes to the document at once (`http-equiv="refresh"`) and has a link with the
    document's name for a browser that does not. No script, nothing loaded
    (`Content-Security-Policy: default-src 'none'`), no referrer. The name is escaped. The address is
    built by us from a validated file id, never copied from metadata, and is only ever `https` at
    `docs.google.com` or `drive.google.com`. The file is not executable.
  - **Its name** is the document's with `.html` behind it, whatever the document is called: "a.html"
    becomes "a.html.html" and does not meet a file "a.html". A document "Plan" and a file "Plan.html" in
    one folder do meet; that is reported like two items of one name, and neither is written over the
    other. Names that differ only in case, the ending's too, are different files here. A document's name
    has to leave room for the ending: more than 250 bytes are reported as too long.
  - **The same document gives the same bytes**, so nothing changes from one sync to the next. The name
    is in the page, so a renamed document gets a new file, and the old one goes.
  - **Which files are ours** `read_link_file` says, strictly: it takes id and name from the page, makes the
    page again and compares every byte. *Ours*: never uploaded as a file. *Edited*: it has our mark and
    is not such a page. *Other*: everything else, one made by hand too. The last two are files of the
    user's. A later version with another page has to go on reading this one.
  - **What the engine has to do:** ask the state database first: a path recorded as an ordinary file of
    the drive, or as the link file of a document, is that. Then the content:
    1. Write over or remove a link file only when it is *ours* with the id of the document recorded for
       that path, checked right before.
    2. *Ours*, renamed or moved: the document is renamed (`document_name`) or moved. Without the ending
       it is not passed on, and the link file gets its name back.
    3. *Ours*, at a path with no record: when the document has no link file left at its recorded path,
       this one is it, moved, and rule 2 applies, however it got there (a copy and a removal, a file
       brought back from the desktop's trash). When Asya Drive put the document into Google's trash,
       it is restored first. Otherwise it is a copy, or another account's: it stays where it is, is
       not uploaded, is reported, and its path is recorded with the id for rule 5.
    4. Recorded as a link file and no longer *ours*: the user's content is kept under a conflict name
       and uploaded as the ordinary file it now is, and the document's link file is made again.
    5. **A link file that is gone does not trash the document by itself** (2026-12-29). A deleted file's
       content may still be on this computer, a link file never held any: moved to the desktop,
       converted by an editor or removed by a script, it would cost the whole document 30 days later.
       So with no other page of that id in the folder (rule 3), the deletion is held and asked about:
       trash the document at Google, or make the link file again. Without an answer the document
       stays, and the link file stays away. A folder that is deleted with link files in it waits at
       Google in the same way, for as long as such a question is open for something in it.
- **Downloads** (`alt=media`, with ranges) always give the content of *now*, and Google does not say
  with the bytes which version it is. Size and MD5 of the whole decide, also over several answers
  and a restart. Without an MD5 the revision (`headRevisionId`) has to be the same before the first
  byte and after the last. MD5 finds damage; it is no protection against forgery and not used as
  one. It comes from the RustCrypto crate `md-5` (MIT or Apache-2.0), as `sha2` does.
- **Writing.** New folders and files get an id fetched beforehand
  ([`files.generateIds`](https://developers.google.com/workspace/drive/api/reference/rest/v3/files/generateIds)) and
  stored before the request, so a repeated creation is a `409` and never a second item. Files up to
  1 MiB go in one request, larger ones through a
  [resumable session](https://developers.google.com/workspace/drive/api/guides/manage-uploads#resumable)
  in parts of 8 MiB, continued only while the local file still begins with what was sent. The
  session's address is a credential: it is stored like OneDrive's, only at `googleapis.com`, and no
  token is sent with it. A session that takes nothing of what is sent (`308` without progress) ends
  with an error after four tries; any error in it that is not known, a `403` too, means a new one, at
  most three times in a row for one content (`MAX_RESTARTS`): then the file is reported and tried
  again much later, since the whole file goes up each time.
  Nothing is deleted for good, and a folder goes to the trash only when the search shows nothing in
  it, since Google would take everything in it along. A folder with
  [limited access](https://developers.google.com/workspace/drive/api/guides/limited-expansive-access)
  (`canListChildren` is `false`) is listed as if it were empty: its contents count as not known, it is
  never trashed, and nothing is put into it. Names are compared as they are on the disk, a document's
  with its `.html`.
- **The race that remains.** Drive v3 documents no `If-Match`. Each write is a look (name, folder,
  content against what was known; the name free, the folder there) and at once one short request; the
  last part of an upload is at most 256 KiB for that reason. A change made elsewhere during that one
  request is overtaken: a rename or a move by the later one, content by ours, or it goes to the
  trash with the item. None of it is lost: the trash keeps it 30 days and the
  [history](https://developers.google.com/workspace/drive/api/guides/manage-revisions) typically 30 days, and
  both can be noticed (the answer to a trash request shows what was trashed; `overtaken` whose
  content is under ours, or that Google's history cannot say), which the engine has to do and tell the
  user. Two items of one name can also arise in it; both are there, and the next look reports them.
- **A folder in the trash takes along what nobody saw.** That is not only the race of one request: the
  look goes through Google's search, which may be behind for longer, and the answer to the trash
  request names the folder alone. So after every folder that went to the trash, also by an earlier try,
  `trash` searches for what went with it. Anything takes the folder out again (`NotEmpty`; `TookAlong`
  with the ids when that is not possible), except, in a folder that was in the trash already, what the
  caller named as known. That search may be behind
  as well, and then only the change log shows it. **The engine therefore has to:**
  1. store, before it calls `trash` for a folder, that it is about to, and keep that until the call
     ended with an answer; after an error or a restart it calls again with the same arguments, since
     the check may not have been made;
  2. name in `trashed_before` the children whose own `trash` was answered with `AlreadyThere`, and
     those the change log said were in the trash, and no others. One answered with `Done` is in the
     trash by itself; when it is not any more, somebody took it out again and wants it;
  3. remember every folder it trashed until the folder is out of the trash or gone (Google empties
     the trash after 30 days);
  4. for every `Trashed` item of the feed, in a full listing too, that was not put there itself
     (`by_itself` is not `Some(true)`), whose folder or a folder above it is one of those, and that is
     not one of `trashed_before`: `restore` that folder, tell the user, and take the folder and the
     item as present again. An item the engine trashed with `Done` is no exception: somebody has taken
     it out since;
  5. tell the user at once of a `TookAlong`.
- **Limits:** `403` with `rateLimitExceeded` or `userRateLimitExceeded`, `429` and `503` slow the whole
  account down, with the [back-off](https://developers.google.com/workspace/drive/api/guides/limits) Google
  asks for (1, 2, 4 seconds and so on, each with up to one more by chance) and by `Retry-After` where
  Google sends it (not documented); a daily limit is left to the caller for an hour. The HTTPS client,
  the account's throttle, the bounded bodies and this back-off (`growing_backoff`; OneDrive's stays
  random from nothing up) are those of `crates/auth`; only the `403` limits are Google's own.
  A `403` whose body did not come whole is no answer (2026-12-29): it may be a limit as well as a refusal,
  so it is asked again and never taken for "not allowed". The same holds for OneDrive's `403`, `409` and
  `400`, whose meaning is in Graph's code. When a write's or an upload's refusal never comes whole, the
  drive is asked once more, and the answer is an error of that item alone, not "offline".
  At most four reads, four downloads and two writes at a time.
- **Checked live: nothing yet.** Google does not document, and the live tests of `crates/gdrive` or a
  look by hand have to show: how a refused page token is answered; whether the log lists what is in
  a trashed or restored folder (the code does not count on it); whether a rename moves
  `modifiedTime`, and whether a document's follows an edit at once; how soon a new item is found by its
  name or in its folder, how long a trashed one still is, and how late the log is; whether the search is
  exact (the answer is compared again here); what `removeParents` does when the item is in another
  folder by then; whether a session's address works without a token and takes `fields`, and what it
  answers after its end; what `trashed: false` does to a folder that is in the trash only through one above it; whether `alt=media` ever redirects (Google's own example follows redirects;
  here one would fail every download); the type a new file gets; whether quick successive versions of
  ordinary files are merged in the history (documented for Google's editors only); which reason the
  limit of 750 GB a day has (as `userRateLimitExceeded` it would be waited for by the second, not by the
  hour); whether `SERVICE_DISABLED` and `ACCESS_TOKEN_SCOPE_INSUFFICIENT` come in `error.details`, as
  Google's newer APIs have them; the reasons
  `cannotDownloadAbusiveFile`, `cannotDownloadFile`, `downloadQuotaExceeded` and `accessNotConfigured`,
  known from public reports only.
- Scope: full `drive` access is a *restricted scope* (Google's verification and a yearly security
  assessment for a public app); `drive.file` is not restricted but only sees files the app created
  or the user picked. With the user's own client id it is full `drive` ("Google sign-in" below, with
  the client secret and machines without a browser); for a client id of ours the decision is open
  (ROADMAP).

**The built-in OneDrive client id** (registered 2026-12-15 by the owner): `ad35f57e-d23f-4a68-a1fb-42d6b1c559c8`,
a Microsoft Entra app registration for all Microsoft account users (personal, work and school), with
no client secret, one "Mobile and desktop applications" redirect URI `http://localhost` (Entra
accepts any port on a loopback redirect, so the daemon listens on a free port of its own) and public
client flows allowed for the device code flow. A client id is not a secret: every desktop client
ships its own. Checked against Microsoft's device code endpoint the same day: it issues a code for
`common`, `consumers` and `organizations`, so the registration exists, accepts every account type and
allows public client flows. The redirect is checked only by a real sign-in: the authorize endpoint
shows its sign-in page even for an unknown client id or an unregistered redirect and reports those
only after the user signs in. Whether `http://127.0.0.1` can be registered next to `http://localhost`
is settled in M1 with the test accounts; until then the listener answers on both loopback addresses
a browser may pick for `localhost` (`127.0.0.1` and `::1`). Work and school users still meet
Microsoft's consent rule for unverified multi-tenant apps (ROADMAP).

**The user's own client id** (decided 2026-12-15): an advanced setting per account lets the user
sign in with an app registration of their own instead of the built-in one, the way rclone does.
Only the client id is configurable, and for Google the client secret that belongs to it; the
authority, token and API endpoints stay the provider's fixed `https` addresses.
It works around tenants that require administrator consent for our app and Google's limits on
unverified apps, and costs the project nothing. A stored sign-in works with the client id it was given
to alone, so for Google that id is in the same item of the Secret Service as the token and the secret
(§8); with another one the user signs in again.

For Google the user makes the client themselves. The steps, as Google's pages describe them (read
2026-12-29, not yet followed by hand; the window's and the CLI's text is made from them):

- **For one Google Account, "Personal mode"** (offered first:
  [quick setup](https://support.google.com/cloud/answer/15544987),
  [what it is](https://support.google.com/cloud/answer/15549945)). Google asks for no verification, shows
  no warning about an unverified app, and the sign-in does not end after 7 days.
  1. Open <https://console.cloud.google.com/auth/overview/personal>, signed in with the account whose Drive
     is to be synced.
  2. Choose or make a Personal mode project, choose the application type "Desktop app", accept the terms
     and continue.
  3. Copy the client ID and the client secret from "OAuth client created". The secret is shown this
     once.
  4. Switch on the Google Drive API for the same project:
     <https://console.cloud.google.com/apis/enableflow;apiid=drive.googleapis.com>, or Menu > APIs &
     Services > Library > Google Drive API > Enable.

  The client works for the account that made it alone, and the project cannot be changed to another
  kind later. In an organisation the administrators may have to allow it.
- **For several accounts, an ordinary project:**
  1. [Make a project](https://developers.google.com/workspace/guides/create-project): Menu > IAM & Admin >
     Create a Project (<https://console.cloud.google.com/projectcreate>); a name, a location where one is
     asked for, Create. It takes up to a few minutes.
  2. [Enable the Google Drive API](https://developers.google.com/workspace/guides/enable-apis) in it, with
     the link of step 4 above (Google's page gives the same one) or by hand.
  3. [Set up the consent screen](https://developers.google.com/workspace/guides/configure-oauth-consent):
     Menu > Google Auth platform > Branding (<https://console.developers.google.com/auth/branding>) > Get
     Started; an app name and a support address, Next; the audience "External" ("Internal" for the
     members of one's own organisation alone), Next; a contact address, Next; agree to the policy,
     Continue, Create. For an "External" app Google's page goes on with Data Access > Add or Remove
     Scopes, where `https://www.googleapis.com/auth/drive` is chosen and saved. It does not say what
     happens without; a look by hand has to show whether this can be left out for an unverified app.
  4. Audience (<https://console.developers.google.com/auth/audience>) > **Publish app**. "In production" and
     unverified is enough
     [for fewer than 100 users](https://support.google.com/cloud/answer/13464323). In
     "Testing" only accounts on the list of test users can sign in, and each sign-in ends after 7 days.
     An "Internal" project has no such status.
  5. [Make the client](https://developers.google.com/workspace/guides/create-credentials): Menu > Google
     Auth platform > Clients (<https://console.developers.google.com/auth/clients>) > Create Client >
     application type "Desktop app"; a name, Create; copy its ID and secret.

  At sign-in Google warns that it did not verify the app; the user goes on past it.
- Google [deletes a client](https://support.google.com/cloud/answer/15549257) that was not used for six
  months, after a mail 30 days ahead, and it can be restored for 30 days. A client can have two secrets
  at once, so one can be replaced without a gap.

**Transport:** all traffic is HTTPS through `rustls` with the system's root store
(`rustls-platform-verifier`, so corporate proxies with their own root work), with no switch that
turns verification off. `Authorization` is never sent after a redirect to another host (download
URLs live on other hosts). The only plain HTTP is the loopback sign-in listener.

**The sign-in code** (`crates/auth` and `crates/onedrive`, decided 2026-12-15 with M1, split 2026-12-29):
- **Where it lives.** `crates/auth` has what every provider shares: PKCE, `state` and `nonce`, the
  loopback listener with its pages, the device code flow, token requests, the reading of an ID
  token's claims, the secret types, the HTTPS client with its waits, and the session. A provider's
  own part stays with its client: `crates/onedrive` has Microsoft's authority, scopes, `AADSTS`
  codes, device code addresses, the checks of `tid`, `oid`, issuer and audience, and SharePoint's
  token. The seam: what a provider refuses is data to `crates/auth` (the trait `Refusal`), so it
  decides nothing by a provider's codes but OAuth's own; the session asks a `Provider` how to refresh
  and whether an answer is for its account; and its errors become the provider crate's own, with
  the codes and texts they had. The safe way is the only one the seam offers (2026-12-29): a
  sign-in's tokens come out only when the answer had a refresh token and an ID token with the
  `nonce` that was sent; a provider crate gets an error's body only after what the request carried
  was taken out of it (every field but the client id, the grant type, the scopes and the redirect
  counts as a secret, so a new one does too); and it has to say what a refresh without an ID token
  means and which of its codes are temporary. Neither crate has Qt, D-Bus or Secret Service: the daemon opens the
  browser, stores the refresh token and compares identities.
- **Scopes:** `openid profile offline_access User.Read Files.ReadWrite.All`. `openid` gives the
  ID token, whose `tid` tells a personal account (Microsoft's consumer tenant
  `9188040d-6c67-4c5b-b112-36a304b66dad`) from a work or school one and gives the organisation's
  tenant id from a structured field; `profile` makes Microsoft put the user's object id (`oid`)
  in it (corrected 2026-12-15 after review: without `profile` the claim may be missing). `oid` is
  required and compared for work and school accounts; a personal account's ID token may leave it
  out, and its identity is then Graph's `/me` alone. The ID token comes straight from the token
  endpoint over TLS in answer to our own request, so its signature is not checked (OpenID Connect
  Core §3.1.3.7); its audience, issuer and tenant are. The granted scopes are checked when the
  token answer carries `scope` (Microsoft's v2 endpoint always sends it): a token that lacks
  `User.Read` or `Files.ReadWrite.All` is refused at sign-in rather than failing on every later
  call, and at a refresh it stops the session (only a new sign-in asks for consent again). An
  answer without `scope` is accepted as granting what was asked (RFC 6749 §5.1: `scope` may be
  left out when it equals the request); a missing permission then shows as Graph's `403` on the
  first call that needs it.
- **The loopback listener** binds `127.0.0.1` on a free port and `::1` on the same one; when
  `::1` has that port taken by someone else, another port is tried (16 times), because a browser
  that resolves `localhost` to `::1` would hand the code to that program; without IPv6 on the
  machine `127.0.0.1` alone is used. It answers only a `GET /` whose `Host` names it and whose
  `state` matches, with a `code` or an `error`; a request has 10 seconds and 8 KiB for its head.
  The redirect counts the moment its request is read and checked, before the reply page is
  written, and that connection is never closed to make room (corrected 2026-12-15 after the
  security review, which showed a flood of connections could close it first). 32 connections at
  most are served; a new one closes the oldest still sending its request, then the oldest
  answering an ignored one, so idle connections cannot lock the browser out. Its pages follow DESIGN §7.3, with a `Content-Security-Policy` that
  allows only the hash of the page's own style (stricter than `'unsafe-inline'`).
- **What the browser's error says:** the redirect carries only `error` and `error_description`,
  so the `AADSTS` number is read from the very start of the description (`AADSTS65001:`) and used
  only to pick the error row; the token endpoint's structured `error_codes` are used where they
  exist. Organisation approval: `90094`, `90095`, `900941`, and never for a personal account (no
  organisation to approve anything); blocked by policy: `50097`, `50105`, `53000`–`53004`,
  `53011`, `530003`, `530032`, `530034`, `530035`; a device code that ran out: `70019`. `65001` ("not consented") is not an administrator's matter: a user who may
  consent is asked again by signing in, so at a refresh it is "sign in again" and elsewhere
  Microsoft's error as it is (corrected 2026-12-15 after review). The tenant id and organisation
  name are never taken from text: on a first sign-in Microsoft gives neither; at a refresh the
  tenant comes from the session's account and the name from the stored identity (Graph's
  `organization.displayName`). Every error has a stable code (`Error::code`) for the D-Bus
  interface and logs, and a "Show details" text (`Error::details_text`), Microsoft's answer when
  there is one. The secrets a token request sent (the authorisation code, the PKCE verifier, the
  device code, the refresh token) are taken out of that answer where it is parsed, plain or
  encoded, before its text is cut (decided 2026-12-22): an answer may quote them, and nothing
  outside `crates/auth` knows the first three to look for. The same goes for a client secret.
- **Device codes:** the verification address is accepted only as exactly one of Microsoft's
  known addresses, host and path: `https://microsoft.com/devicelogin` and `/link` (with or
  without `www.`), `https://login.microsoftonline.com/common/oauth2/deviceauth` and the same on
  `login.microsoft.com`; no user name, port, query or fragment (tightened 2026-12-15 after the
  security review: the address is shown for the user to type, and any other path on a Microsoft
  host could be an open redirect). Microsoft's `message` text is never shown. A poll that fails
  for a moment (no answer, throttled, `408`, `5xx`, `temporarily_unavailable`, `server_error`) does
  not end the sign-in: polling goes on, 5 seconds slower each time (at most 60) and not before the
  provider said (RFC 8628 §3.5; 2026-12-29). The code's lifetime ends it all, also a poll that hangs
  or waits, with 10 seconds of grace for an answer on its way. Cancelling ends it at once. The user
  code is not in any `Debug` output of the sign-in crates. Errors of the device code request itself
  are classified on their own.
- **Identity, canonical form:** personal user ids and personal drive ids lowercase and padded
  to 16 digits (Graph returns the same personal id in either case and sometimes without its
  leading zero); work user ids (GUIDs) lowercase; work drive ids (`b!…`) kept exactly. A work
  account's Graph user must be the ID token's `oid`, and the drive type must match the account
  kind (`personal`, `business`). The same user with another drive (an organisation that
  recreated the user's OneDrive) is its own error, `DriveReplaced`, not "different account";
  either way nothing syncs. The organisation's name is only shown: any failure reading it (other
  than "sign in again") leaves it out instead of failing the identity. Quota is kept raw.
- **No OneDrive:** `/me/drive` answering `404` is "No OneDrive" for every account; for a work
  or school account so are `403` with Graph's code `accessDenied` (the organisation gives the
  user no OneDrive) and `400` with Graph's code `BadRequest` (no SharePoint Online licence: our
  request is fixed and valid, so a `400` cannot be about it). They are told apart by status and
  `error.code`, never by the message (decided 2026-12-15). Microsoft does not document these
  answers for this case: the live tests with the work test account must confirm them, and the
  fixtures change if they differ.
- **Refresh:** a `Session` renews the access token five minutes before it expires (halfway for
  short lifetimes), refreshes once on `401` (concurrent `401`s share one refresh), and hands each
  rotated refresh token to the caller before using it. The tokens of a sign-in carry the client
  that got them, so a session cannot be built with another client; a stored refresh token is
  used only with the client id stored with it (otherwise "sign in again"). **A request to the token
  endpoint runs in a task of its own** and goes on when its caller gives up (2026-12-29): the new
  refresh token is only in the answer. Microsoft
  [does not revoke the old one](https://learn.microsoft.com/en-us/entra/identity-platform/refresh-tokens)
  when it gives another, but with a provider whose refresh tokens work once the sign-in would be lost. After
  the session itself is dropped the request has another minute, and its rotated token is stored only
  if the account still exists. **A session that replaces another one takes over from it**
  (`Session::take_over`, 2026-12-29): the old one asks nothing more, its request under way is waited for, and
  the new one goes on with the newest refresh token when the stored one was replaced already. The daemon keeps
  each account's last session for this, also between two of its tasks, until the account is signed out. A refresh's ID
  token, when there is one (OpenID Connect Core §12.2 lets it be missing), must name the session's account (tenant, and `oid` when both sides have one); one that
  names another account is refused (`AccountMismatch`) and its tokens are not used or stored.
  For a personal account the ID token can only show the consumer tenant, so the daemon reads the
  identity from Graph and compares it with the stored one on every start, before any sync. A
  refresh answer that asking again cannot change (`invalid_grant`, `interaction_required`,
  admin consent, policy, `invalid_client` and the other OAuth client errors, missing scopes, an
  account mismatch) stops the session: later calls return the same error without asking
  Microsoft again. Offline and throttled refreshes are tried again (decided 2026-12-15 after
  review).
- **Throttling:** `429` and `503` wait `Retry-After` (seconds or an HTTP date, capped at a day),
  but at least the back-off step and at least a second, so `Retry-After: 0` cannot make a tight
  loop; without it they back off with full jitter (1 s doubling to 32 s); `500`, `502`, `504` and
  connection errors of reads back off too; four attempts at most. A wait of up to five minutes
  applies to every request of the same account; a longer one is returned at once as `Throttled`
  for the caller to schedule, and the account's other requests wait five minutes at most, never
  the whole of it (corrected 2026-12-15 after the security review: a `Retry-After` of years used to
  freeze every later call). Throttling is per account (Graph and the token endpoint each) and per
  sign-in attempt, so one account's `429` never holds up another account's refresh or a new
  sign-in. At most four Graph requests per account are in flight. `POST`s are never repeated after
  a transport error (a code works once). Each request has 60 seconds to finish; file transfers
  (M3) set their own limits.
- **TLS:** rustls with the aws-lc-rs provider (rustls's default, with post-quantum hybrid key
  exchange; rustls 0.23.48 deprecated its *ring* provider for lacking it) and
  `rustls-platform-verifier`; redirects are not followed; proxies come from the environment.
- **Test addresses, never in a shipped program:** the fake server's addresses can be given only
  through a `test-endpoints` feature that `crates/onedrive`'s own dev-dependency enables, and with it
  the feature of the same name in `crates/auth`, without which no client can be built that speaks
  plain HTTP. Cargo does not
  carry dev-dependency features into normal builds; test builds of the whole workspace do unify
  them (once the daemon depends on this crate, its test binaries have the feature too, which ships
  nothing). CI fails when a normal build of `asya-drived` or `asya-drive` enables it (`cargo tree`), and
  it accepts only plain HTTP to `127.0.0.1`, `::1` or `localhost`. An earlier `compile_error!` for
  builds without debug assertions was removed (2026-12-15): it broke `cargo test --release` and the
  distributions' `%check`, which build tests in release mode.
- **Secrets in memory:** tokens, codes, verifiers and device codes are `secrecy` types (zeroised,
  redacted `Debug`), copied in at their exact size with the string they came from wiped; request bodies and the `Authorization` header are handed to the HTTP client
  in buffers wiped when it drops them; response bodies are read into zeroising buffers capped at
  1 MiB. Buffers inside hyper and rustls are beyond our reach.
- **Google sign-in** (decided and written 2026-12-29 from Google's pages as read that day; not built;
  `src/signin.rs` and `src/session.rs` of `crates/gdrive`, on `crates/auth`):
  - **Flow:** Google's [flow for desktop apps](https://developers.google.com/identity/protocols/oauth2/native-app): the system browser, a
    loopback redirect and PKCE `S256`; authorisation at `https://accounts.google.com/o/oauth2/v2/auth`,
    tokens at `https://oauth2.googleapis.com/token`. The redirect is `http://127.0.0.1:{port}` on a
    free port, as Google recommends for a client of the type "Desktop app"
    ([still supported there](https://developers.google.com/identity/protocols/oauth2/resources/loopback-migration)), so nothing listens on `::1`.
  - **What is asked:** `openid email` and `https://www.googleapis.com/auth/drive`, with
    `access_type=offline` and `prompt=select_account consent` (for an account that signs in again
    `consent` with its address as `login_hint`): Google gives a refresh token the first
    time alone unless it asks for consent again
    ([OpenID Connect](https://developers.google.com/identity/openid-connect/openid-connect)). A `nonce` is
    sent and has to come back in the ID token, whose `iss` and `aud` are checked too. The account is
    the ID token's `sub`, never its e-mail address, which can change. At a new sign-in of an account
    `NewSignIn::ensure_same_account` compares it with the stored one before anything is stored
    (`another_account`), since the user can pick any account on Google's page.
  - **Scope:** the full `drive`, a [restricted scope](https://developers.google.com/workspace/drive/api/guides/api-specific-auth):
    a sync folder has to see files that Asya Drive did not make. It works for a client id of the user's own, behind
    Google's warning about an app it did not verify. For a client id of ours it needs Google's
    verification (ROADMAP, phase 2).
  - **Fewer scopes than asked:** the user can leave Drive out on Google's page, so `scope` of the
    answer is compared exactly; without `drive` the sign-in is refused (`PermissionsNotGranted`).
  - **The form of both is checked before anything is sent**, and a wrong one says what it is: the two
    fields mixed up, quotation marks around it, a part of an ID, a secret copied from the console's list, where most of it is
    hidden. Google documents the end of a client ID (`.apps.googleusercontent.com`) and nothing about
    secrets, so a secret is not refused for its beginning.
  - **Refusals.** Each of Google's codes that the user can do something about is an error of its own,
    told by the code and never by the words beside it:

    | Google's code | Where | Error (`code()`) | For the user |
    | --- | --- | --- | --- |
    | `access_denied` | redirect | `declined` | they said no on Google's page |
    | `access_denied` | Google's page | none (`not_a_test_user`) | the project is in "Testing": publish it, or add the account to its test users |
    | `invalid_client` | page, redirect | `client_not_found` | no such client ID: copy it again |
    | `invalid_client` | code exchange | `client_secret_wrong` | copy the secret again or make a new one |
    | `invalid_client` | refresh | `client_secret_replaced_or_gone` | it worked before: the secret was replaced or disabled (enter the new one), or the client is gone (make another) |
    | `deleted_client` | any | `client_deleted` | restore the client or make another |
    | `redirect_uri_mismatch` | any | `client_type_wrong` | make a client of the type "Desktop app" |
    | `unauthorized_client` | redirect, code exchange | `client_type_wrong` | the same; from RFC 6749, not on Google's pages, and at a refresh `provider_error` |
    | `invalid_request` | page | `client_type_wrong` | the same, most likely: our request is always the same, the client is not |
    | `org_internal` | page, redirect | `client_of_organisation` | the project is for the members of an organisation |
    | `client_user_mismatch` | page, redirect | `client_of_another_account` | a Personal mode project of another account |
    | `admin_policy_enforced` | any | `blocked_by_policy` | the administrators have to allow it |
    | `invalid_grant` | refresh | `sign_in_again`, or `sign_in_expired` (below) | sign in again |
    | `accessNotConfigured` | Drive API | `api_not_enabled` | enable the Google Drive API; the session goes on by itself then |

    **Most of these Google shows on its own page and sends the browser nowhere**, so Asya Drive hears
    nothing and waits. While it waits, the window offers what the codes on that page mean
    (`GOOGLES_PAGE`). That `access_denied` there means a missing test user is known from reports, not
    from Google's pages, and `invalid_client` is documented for a wrong secret alone, which is not in that
    address.
  - **The client secret:** a desktop client of Google's comes with one. Google's reference calls it optional
    in both token requests and does not count on an installed app keeping it. The user enters it with
    their client id, and Asya Drive sends it to the token endpoint in both requests, never in an address. It is the user's, so it is
    treated as the refresh token is: in the Secret Service only, in the same item as the token (§8), a `ClientSecret` in memory, taken out
    of Google's errors, never in a file or a log. Asya Drive ships none. Whether Google really takes the requests
    without it is for a live test; until then it is asked for.
  - **Refreshing:** Google's sample of a refresh answer has no ID token, and its pages don't say whether
    one always comes, so one that is missing is taken and one that names another `sub` ends the
    session. They name no temporary refusals of the token endpoint either; `rate_limit_exceeded`
    (`403`, in the field `error_code`) is documented for device codes alone, and is treated as
    temporary wherever it comes. `iss` is `https://accounts.google.com` or `accounts.google.com`.
    The live tests have to show what really comes.
  - **Refresh tokens** are not rotated in general: an answer without one keeps the old one, and one
    that has another is handled as Microsoft's rotation is. They [end](https://developers.google.com/identity/protocols/oauth2#expiration)
    when the user takes the access back, after six months without use, when an account has more than
    100 for one client id, by an organisation's session rules (`invalid_grant` with `error_subtype`
    `invalid_rapt`), and **after 7 days for a project whose publishing status is "Testing"**. Google's
    answer is `invalid_grant` for all of them, so the time of the sign-in is stored with the account,
    and where two causes look the same the user is told both (`sign_in_expired` with an `Expiry`):

    | What is known | `Expiry` | What the user is told |
    | --- | --- | --- |
    | Google said at the sign-in when it ends (`refresh_token_expires_in`), not about 7 days later | `TimeLimit` | the access was given for a limited time |
    | Google said that it ends after about 7 days | `TestingOrTimeLimit` | the project is in "Testing" (publish it), or the access was given for a week |
    | Google said nothing, and the token is refused 7 to 14 days after the sign-in | `TestingOrTakenBack` | the project is in "Testing", or the access was taken back |
    | anything else | none: `sign_in_again` | sign in again |

    Google documents `refresh_token_expires_in` for access given for a limited time alone; that it also
    comes for "Testing" is known from reports. `SignInTime::will_end` gives the first two right after
    the sign-in, so the window can say it beforehand.
  - **Signing out revokes nothing at Google:** [revoking](https://developers.google.com/identity/protocols/oauth2/native-app#tokenrevoke) ends every token of
    the whole project for that user, so it would sign out the user's other computers. As with Microsoft
    the key is deleted here, and the page for taking the access back at Google is named.
  - **Machines without a browser:** Google's [device flow](https://developers.google.com/identity/protocols/oauth2/limited-input-device) allows only
    a fixed list of scopes, and of Drive's just `drive.appdata` and `drive.file` (looked up again on 2026-12-29;
    Google's page is of 2026-11-19), so there is none for a whole Drive, and Google no longer supports copying a
    code by hand. The CLI prints the sign-in address and the user opens it on another device; its
    last page, on `127.0.0.1`, cannot load there, and the user pastes that page's address into the
    CLI, which checks the `state` as the listener does and exchanges the code with its PKCE verifier. Over SSH, forwarding
    the port to the listener works too. The entry point is `BrowserAttempt::pasted_redirect` in
    `crates/auth` (2026-12-29): the address goes through the listener's own parser as the request that
    browser would have sent (host, port, path, `state`, one code or one error), a wrong one changes
    nothing and may be pasted again, and the listener stays open beside it. Any provider's
    browser sign-in has it.
  - **Checked live: nothing yet.** `tests/live/signing_in.rs` of `crates/gdrive`, or a look by hand, has
    to show: whether the token requests are taken without the client secret; whether a refresh always has
    an ID token, and which `iss`; what a wrong secret and an ended token really answer; whether
    `refresh_token_expires_in` comes for a project in "Testing"; what Google's page shows for a wrong
    client ID, a wrong client type, an account that is no test user or not the Personal mode project's
    own, and whether any of these comes back in the redirect; whether Personal mode gives the full
    `drive`; whether the project chosen in the first step is still chosen when the API is enabled.

**Reading the drive** (`crates/onedrive`, decided 2026-12-15 with M2). Graph's contract as read
that day from Microsoft's pages: [driveItem: delta](https://learn.microsoft.com/graph/api/driveitem-delta),
[list children](https://learn.microsoft.com/graph/api/driveitem-list-children),
[driveItem](https://learn.microsoft.com/graph/api/resources/driveitem),
[itemReference](https://learn.microsoft.com/graph/api/resources/itemreference),
[remoteItem](https://learn.microsoft.com/graph/api/resources/remoteitem),
[hashes](https://learn.microsoft.com/graph/api/resources/hashes),
[fileSystemInfo](https://learn.microsoft.com/graph/api/resources/filesysteminfo),
[best practices for scanning](https://learn.microsoft.com/onedrive/developer/rest-api/concepts/scan-guidance)
and the [OneDrive error codes](https://learn.microsoft.com/onedrive/developer/rest-api/concepts/errors).
- **Addresses.** `GET /drives/{drive-id}/root/delta`, `/drives/{drive-id}/root/children` and
  `/drives/{drive-id}/items/{item-id}/children`, never `/me/drive/…`: every request names the
  drive the account was bound to, so after an organisation replaces a user's OneDrive the old
  drive's requests fail instead of quietly reading another drive (§6, one root, one drive). Each
  id is percent-encoded as one path segment (only ASCII letters, digits and `-._~!` stay as
  they are, so `/`, `%`, `?`, `#`, `:` and `\` cannot add a segment, a query or Graph's
  `:path:` syntax), ids are 1 to 512 bytes of visible ASCII and never `.` or `..`, and the
  address built is checked to be on Graph exactly as built.
- **What is asked for.** `$select=id,name,size,eTag,cTag,lastModifiedDateTime,fileSystemInfo,
  parentReference,file,folder,package,remoteItem,root,deleted` and `$top=200` (children's
  documented default page size; delta documents `$select` and `$top`). Graph carries the query
  into the links it returns (the scanning guide's example shows `$select` in a `deltaLink`).
  `fileSystemInfo.lastModifiedDateTime` is the time the uploading client gave the file (the one
  to give the local copy); `lastModifiedDateTime` is the service's.
- **Links.** `@odata.nextLink` and `@odata.deltaLink` are followed only when they are `https` on
  `graph.microsoft.com` (no other port, no user name, no fragment) under `/v1.0/`: checked when
  a page is read and again before the access token goes with one, since stored links come back
  from the state database. At most 16 KiB of visible ASCII; never logged (`Debug` prints the
  length), since the link is the account's position in its change feed. A delta page must carry
  exactly one of the two (the documented shape); neither or both refuses it.
- **A page is taken whole or refused whole.** Its body is capped at 8 MiB (a `Content-Length`
  over it is refused unread) and it holds at most 5,000 items, counted while it is parsed, so a
  hostile server can make a page fail but not make us allocate without bound; JSON nesting is
  bounded by serde_json's recursion limit, and nothing read is indexed or unwrapped. Unknown
  fields are ignored, and an optional field that is missing, `null` or of another type counts as
  absent (a size, a time, a tag). An item is never dropped on its own: once a full enumeration
  ends, the state database marks what it did not list as missing, so a dropped item would look
  deleted. A page is refused (`InvalidResponse`, nothing of it is used, the item's id logged but
  never its name) only when no reading of it is safe: an item id that is not valid, a root of
  another drive, a page after which the drive has two roots or its root is deleted (judged by each
  item's last entry, since 2026-12-22: "deleted" and then "there" is there), or links that break
  the rules above. Names `.` and `..` and names over 255 bytes are kept and left to the local side
  to report (§6). **A facet counts only when it is an object** (decided 2026-12-22): `"deleted":
  false`, `0` or text says nothing, so it deletes nothing, makes no item the root and no file a
  folder. An item left without a facet is `Unknown`: kept, never synced.
- **An unusable item does not stop the others** (decided 2026-12-22; before, it refused its page,
  and since Graph would send the same page again the whole account stood still for ever, against
  §6's rule that such names are reported). A present item whose name cannot be used (missing,
  empty, over 2,048 bytes, holding `/` or NUL; OneDrive's 400 UTF-16 units of path are at most
  1,200 bytes) or whose parent cannot (missing, not an id, itself), and any item, deleted ones
  included, whose `parentReference.driveId` is another drive (personal ids compared in their
  canonical form; what is said there may be about something else), is `ItemChange::Unusable`, with
  its id, the reason, its parent when that is known, and its raw name only to be shown. It counts
  as listed, so it never looks deleted; it is reported and never synced (§6, "Unusable items").
  A deleted item's bad name or parent counts as absent, since deleted items are matched by id.
  The root needs neither: its name is only shown (`root` when it has none that can be used) and
  its parent is dropped.
- **The hash** is `Known`, `Missing` or `Malformed` (`FileHash`); only `Known` compares, the
  other two are an unknown hash. A malformed one is logged at `warn` with the item's id (never
  its name), since Graph documents the hash as "if available", not as another text (decided
  2026-12-15 with the QuickXorHash review).
- **Personal and work drives** (the delta page's tables): delta never carries
  `parentReference.path` ("track items by id"); on work drives created and modified items have
  no `cTag`, and deleted items no `cTag` and no name; on personal drives deleted items have no
  `cTag` and no size. The root is in the first enumeration on both; a work drive's root carries a
  `parentReference` naming only its drive, which the parser checks and drops (the root has no
  parent). The same id may appear more than once in a sequence; every entry is handed on in
  Graph's order and the last one counts. Graph's note that a folder is deleted locally "only if
  it is empty after syncing all the changes" is the engine's rule too (§6).
- **Expired links and resyncs.** Graph answers `410 Gone` when it cannot give the changes since a
  link, with `resyncChangesApplyDifferences` or `resyncChangesUploadDifferences` (the OneDrive
  error list also spells them `resyncApplyDifferences`, `resyncUploadDifferences`, and has
  `resyncRequired`), at the top or in any `innerError` (read 16 deep at most). Each becomes a
  typed `DeltaAnswer::Resync(ApplyDifferences | UploadDifferences | Unspecified)`, never an
  error and never an empty page; any resync code under another status counts too, and a `410`
  without a known code is `Unspecified`, handled as `UploadDifferences`, the more careful one.
  The `Location` header's fresh link is not followed: a new enumeration from our own address is
  the same "fresh enumeration from scratch", with our `$select` and `$top`, and one fewer
  address taken from outside. What the engine does with it (§6): a full enumeration compared
  with the base, never a deletion because of the resync alone; items it does not list become
  missing in the state database and fall under the safety limits. `ApplyDifferences` lets the
  server's version win, deletions included (to the trash, within the limits), for items whose
  local copy still matches the base; `UploadDifferences` and `Unspecified` upload again local
  items the server did not list, and files that differ keep both copies.
- **A link that Graph refuses** (decided 2026-12-22). Public issue reports describe delta links
  answered with `400` ([#1408](https://github.com/OneDrive/onedrive-api-docs/issues/1408)) and next
  links answered with `404` ([#1476](https://github.com/OneDrive/onedrive-api-docs/issues/1476)) on
  personal drives; we have not seen either ourselves. Asking again would fail for ever, and taking
  the `404` for a drive that is gone would be worse. So a `400` or `404` to a stored link, a
  stored link that is not on Graph, and a page that names its own link as the next one are the
  typed `DeltaAnswer::LinkRefused`; a resync code in the answer counts first. The state database's
  `recover` (§6) says where to go on. Only a `404` to a request from our own address
  (`DeltaFrom::Start`) means that the drive is not there; and a `410` or a resync code to it is an
  error (`Provider`), tried again later like any other, since a resync would only ask for the same.
- **A refused page** (decided 2026-12-22) would come back the same for ever if it were only asked
  for again. The caller hands `InvalidResponse` from `delta_page`, and `InvalidPage` from the state
  database, to `recover` as `Failure::PageRefused`: the sequence again, then a full enumeration,
  then the account stops with a report. Nothing of the page is used and nothing is deleted.
- **Sequences that never end** (decided 2026-12-22). Reports describe next links that bring the
  same items again and again, each time with a new link
  ([#1424](https://github.com/OneDrive/onedrive-api-docs/issues/1424),
  [#1620](https://github.com/OneDrive/onedrive-api-docs/issues/1620); not seen by us). A next link
  equal to the one requested is refused at once, and the state database stops a sequence after 100
  pages in a row that list no item it had not listed (§6).
- **Error answers** (decided 2026-12-22) are read to 64 KiB (Graph's are a few hundred bytes) and
  parsed once. A larger one counts as empty and its status still counts, so a `410` is a resync
  whatever its body holds.
- **Redirects** are not followed: a `302` is Graph's answer, so the access token never goes to
  another host.
- **Compression is off** (recorded 2026-12-22): the HTTP client is built without decoders and sends
  no `Accept-Encoding`, so the caps count the bytes that are parsed. Turning it on would save
  traffic on first enumerations, and needs a cap on the decoded bytes as they come out of the
  decoder, not only on what arrives, and a test with a decompression bomb.
- **Headers.** No `Prefer` header is sent. `hierarchicalsharing` and `deltashowsharingchanges`
  are about sharing information, which we do not ask for; `deltashowsharingchanges` needs
  `deltashowremovedasdeleted` and `deltatraversepermissiongaps` and, to be processed correctly,
  `Sites.FullControl.All`; all of them are for permission scanning on work drives, where a
  user's own drive has no permission gaps. They come back with shared folders (phase 4), where
  losing access to an item matters. `deltaExcludeParent` is not sent: the parents keep each page's
  tree whole. `token=latest` is not used: Graph says a full local copy must start with a full
  delta enumeration.
- **`Prefer: Include-Feature=AddToOneDrive` is not sent either** (decided 2026-12-22). A public
  report ([#1891](https://github.com/OneDrive/onedrive-api-docs/issues/1891), open) says that since
  2025 personal drives leave the shared folders a user added out of delta and children, with or
  without this header. Shortcuts are only shown before phase 4, so one that is missing costs a line
  in the folder tree and never a file: a shortcut has no base, so its absence deletes nothing.
  Depending on a header that is reported not to help would only be another difference to test.
  A live test compares delta with and without it and fails if they differ, which reopens this
  decision; phase 4 has to settle it.
- **Personal Vault** (recorded 2026-12-22, from reports, not checked by us): the vault's folder may
  appear in the root's children, without any facet we know, while delta does not list it. It is
  then `ItemKind::Unknown` in a listing and absent from the tree, and is never entered or synced.
  Its name stays taken: a local item in the root with the vault's name (which depends on the
  account's language) would collide on upload with a remote item we do not know. The upload fails
  (`conflictBehavior` = `fail`) and the local item is reported as a name the remote side holds;
  it is never renamed, merged or deleted (M4).
- **Children** are for looking at one folder now; the tree comes from delta only (Graph: paging
  children is not guaranteed to return every item while the folder changes). Deleted items in a
  listing are left out.
- **Shared items** (`remoteItem`: a folder someone shared that the user added to their OneDrive,
  or a work drive's shortcut to a library) are `ItemKind::Shortcut` with their target's drive,
  id and kind. Decided for M2 to M6: shown in the folder tree for what they are, never as an
  empty folder or a file, and never entered, downloaded, uploaded into or deleted; syncing them
  is phase 4 ("OneDrive shared folders"). Their content lives in another drive and is not in this
  drive's delta, so a folder in their place would hold nothing and would later look as if
  everything in it had been deleted; and writing into someone else's folder needs its own design
  (their drive's delta, permissions that can be withdrawn). A local item with a shortcut's name
  is reported as a name the remote side holds, never merged into it. Packages (`package`, such as
  a OneNote notebook) are shown as one item and not synced, the same way.
- **Errors.** Any other Graph error is `Provider` with its status and code (`404` on delta means
  the drive is not there, on children that the folder is not), never an empty page. Throttling,
  retries, the four-request limit and the `401` refresh are the session's, as for every Graph
  call.
- **Checked live** (waiting for the test accounts, ROADMAP M2): that personal drives honour
  `$select` and `$top` in delta, accept `/drives/{id}` with the canonical (lowercase, padded) id,
  and write `parentReference.driveId` in a form the canonical comparison matches; that children
  and delta give the same item the same id byte for byte; that no `quickXorHash` is malformed;
  and the shapes of deleted items on both drive types. The fixtures change if Graph differs.
  Added 2026-12-22, each known only from the reports linked above: whether the Personal Vault is in
  children and not in delta, and with which facets; whether delta lists added shared folders, with
  and without the header; what an old or damaged delta link and next link are answered with;
  whether a sequence ever repeats itself; and whether a personal drive's root id changes
  ([#1890](https://github.com/OneDrive/onedrive-api-docs/issues/1890)). The last three cannot be
  provoked at will: the fake server covers them, and the live runs log them if they happen.
  And one that no report settles: **what delta lists when a folder is restored from the recycle
  bin**, on both drive types: the folder alone or everything in it, and whether an item deleted
  before the folder stays away. The state database takes either (§6, "What comes back"). To check
  with it: a folder this database never saw (deleted before the first enumeration, restored after)
  that is listed alone cannot be told from a new, empty one; if Graph does that, its
  `folder.childCount` has to be compared. And a file deleted at one poll, then its folder deleted
  and all of it restored before the next: whether that poll lists the file, since it stays deleted
  here if only the folder is listed (§6, "What comes back").
- **For uploads (M4), recorded 2026-12-22:** a report
  ([#1934](https://github.com/OneDrive/onedrive-api-docs/issues/1934), not checked by us) says that
  uploading a file named like `v1.0.0` by path to a personal drive answers `201` but creates
  `_api/v2.0.0`, with another name and parent. So an upload is recorded as done only when the
  returned item has the name and the parent that were asked for; anything else (`Misplaced`) is to
  be reported, the wrong item is left where it is, and the local file still counts as not uploaded.
  The live tests upload such names.

**One item by id** (`crates/onedrive`, `Graph::item`, decided 2026-12-22), for what delta merely left
out (§6, "Silence is not a deletion"). Contract:
[driveItem: get](https://learn.microsoft.com/graph/api/driveitem-get),
[Graph errors](https://learn.microsoft.com/graph/errors) and the
[OneDrive error codes](https://learn.microsoft.com/onedrive/developer/rest-api/concepts/errors), read
that day.
- **The request** is `GET /drives/{drive-id}/items/{item-id}` with delta's `$select`, not
  `/me/drive/…`, for the reason above ("Addresses"): after a user's OneDrive was replaced,
  `/me/drive` is another drive, in which every item of the old one is missing.
- **`Gone` is said on proof alone**, since a local copy goes to the trash because of it. Graph has one
  code, `itemNotFound` ("the resource could not be found"), for an item and for a drive that is
  not there. So proof is a `404` whose code is exactly `itemNotFound`, with no inner code that says
  anything else, **then** the drive's root read successfully and shown to be this drive's, **and
  then** the same `itemNotFound` for the item once more: a drive that was away for the first request
  alone looks like a missing item otherwise. When the last answer has the item, it is there. A
  `404` with another code, an empty, unreadable or oversized body, a `410` (documented only as
  "no longer available at the server"), `400`, `403`, throttling, being offline, and an answer
  about another item are errors, and delete nothing. The error pages say to rely on codes and
  never on messages, so the message is not looked at. The two further requests are made only for
  items that are missing.
- **An item that comes back with the `deleted` facet is `Gone` too** (`GoneProof::Deleted`): it is
  Graph's positive statement about this id, the one delta makes and the engine already acts on. As
  in delta only an object counts, and one said of another drive's item is `Unusable`. Graph
  documents deleted items here only with `includeDeletedItems=true`, which is not sent.
- **Not known until it is seen live:** what Graph answers for an item inside a locked Personal Vault,
  and for one whose permission was taken away. Were either an `itemNotFound` while the root can be
  read, `Gone` would be said of an item that exists. Until then the engine must not take the
  Vault's items for deleted.
- **Unusable items and shortcuts are there**, as in delta. Ids are matched without regard to letter
  case.

**Downloads** (`crates/onedrive`, `Graph::download` and `PartialFile`, decided 2026-12-22 with M3). Contract:
[download driveItem content](https://learn.microsoft.com/graph/api/driveitem-get-content), the
[driveItem](https://learn.microsoft.com/graph/api/resources/driveitem) and
[hashes](https://learn.microsoft.com/graph/api/resources/hashes) resources and the
[OneDrive error codes](https://learn.microsoft.com/onedrive/developer/rest-api/concepts/errors), read
that day.
- **Two forms of the answer.** `GET /drives/{drive-id}/items/{item-id}/content` with the access token
  answers `302` with a pre-authenticated address on another host, valid "for a limited time". That
  address is asked without `Authorization`; it is never logged, stored or part of an error. **From
  1 April 2027** work and school drives give no redirect: the content comes from Graph itself, in
  the one request with the same token
  ([Microsoft's announcement of 2026-10-08](https://devblogs.microsoft.com/microsoft365dev/pre-authenticated-tempauth-urls-are-retiring-move-to-microsoft-entra-id-tokens-before-april-1-2027/);
  a tenant can switch it on earlier). Both forms are taken, whichever comes, and a `200` or `206` from
  Graph goes through the same rules as the host's. The token goes to Graph alone, never to where a
  redirect points. `Range` goes to `/content` only once Graph has answered with content itself,
  since the page forbids it for redirects; so after a restart the first answer is dropped at its
  head and asked for again with the range.
- **The rule for the address:** absolute, `https` on port 443, a public DNS name (no IP address, no
  single label, no `localhost`, `.local`, `.internal`, `.home.arpa`, `.lan`, `.home`, `.corp`,
  `.test`), no user name, password or
  fragment, at most 16 KiB. **There is no list of allowed hosts:** Microsoft names none in the
  contract (its example is on `files.1drv.com`; `sharepoint.com` and
  `microsoftpersonalcontent.com` are in use too), so a list would stop every download the day a
  host is added, and would protect little: the address comes from Graph over TLS, which
  gives the hash as well, nothing secret of ours goes to the host, its certificate must be valid
  for its name, and the bytes are checked. The host's own redirects are not followed: an expired
  address may lead to a sign-in page.
- **Which version.** The caller names the version it wants (size, hash, tags from delta) and gets
  that one or an error. With a size and a hash the bytes prove themselves, and no further request
  is made. Without a hash the item is read before and after, and its `cTag` (else `eTag`) must stay
  the same. Two versions are the same content when their sizes agree and the first of hash, `cTag`
  and `eTag` that both have is equal.
- **Going on after a break** is a `Range` request to where the content comes from. Its answer is joined
  to what is there only when `Content-Range` begins at the byte asked for with the file's size as the total, and the host's `ETag` is not another one; without a
  hash to settle it at the end, only when both answers have the same strong `ETag`. In every other
  case (the page says a range may be ignored) the whole content is asked for, its start compared
  with what is written, and only the rest written. So no answer has to be trusted for a resume,
  and a server without ranges only costs time. A range nobody asked for is a failed try.
- **What is written belongs to a version.** `Partial` keeps the one it was fetched as; for another
  version its bytes are compared with the source before they count, and are `PartialUnusable` when
  they are not its start. It is used up once the download is done.
- **After a restart** the caller reads its temporary file back through the hasher. With a hash, the
  range follows and the end proves everything; without one, the file's bytes are always compared
  with the source first, since a power cut can leave zeros in a file of the right length.
- **The end.** Size and QuickXorHash must be Graph's. When there is no usable hash the answer says
  `SizeOnlyHashMissing` or `SizeOnlyHashMalformed`, never "checked". A wrong hash is `PartialUnusable`
  (start again, at most `MAX_RESTARTS` times) unless everything came in one unbroken answer with a
  length: a connection that broke once must not make a healthy file look refused. One unbroken
  answer is judged by the next rule.
- **Files served otherwise than described** (`Checked::AsServed`, decided 2026-12-22). For some files
  Graph serves other bytes than its size and hash say, always the same ones: protected files, some
  SharePoint and old `.doc` files, Live Photos (`.heic`, of which only the still picture is sent;
  [rclone's notes](https://rclone.org/onedrive/)). Refusing them would leave healthy files
  unavailable for ever. They are accepted only when **all** of this holds, otherwise `ContentDiffers`:
  - the bytes came in one unbroken `200` with a `Content-Length`, received in full, nothing joined;
  - a second full fetch from a fresh address, hashed and not written, has the same length and hash;
  - the item, read before and after that second fetch, is the version wanted, with the same `cTag`
    (which it must have), size and hash;
  - its `lastModifiedDateTime` is there and at least an hour before the `Date` header of Graph's
    answer that gave it. A content host behind Graph sends the version **before**, twice the same,
    while the item already describes the new one; an hour is our choice, Microsoft names no limit.
    This machine's clock is never used; without a readable `Date` nothing is accepted;
  - the hash is not that of the bytes the caller holds of another version (`RemoteFile::held`): that
    is the old version again;
  - it is not empty when Graph's size is not, and not `text/html` unless the item is HTML by its type
    or name: that is what a fault looks like.

  Such a file is **not** hash-checked, and nothing may say that it is: a server that damages it the
  same way twice would not be noticed, nor would a host more than an hour behind when the caller holds
  no earlier version. To be seen live: whether a client that sets a file's times can move
  `lastModifiedDateTime` into the past, which would defeat the hour. `ContentDiffers::try_later` is
  true when waiting may help (changed less than an hour ago, or not known; the held bytes sent
  again; a change seen in between), false when only a change of the item can. A size that differs is asked for once more before any of
  this. The ordinary Office files of SharePoint are mostly another matter: they are changed
  **after an upload**, and then size and hash describe what is served.
- **The engine's duties for `AsServed`:** keep Graph's description and the served size and hash apart
  in the base; compare the local file with the served hash, the remote item with the description;
  never upload because those two differ; make a local edit a conflict copy, since an upload would
  replace what we never saw; when a folder is excluded, do not count such a file as proven to be in
  the cloud; tell the user, and for `.heic` that only the still picture is sent. When a new version of a
  file is fetched, give the hash of the bytes held of the old one as `RemoteFile::held` (after
  `AsServed` the **served** hash); leave it out when the same version is fetched again. For
  `ContentDiffers`: leave what is there and never upload over it; with `try_later` try again in an
  hour, then ever more rarely, and report the file if it stays so; without, report it and try again
  when the item changes.
- **Errors.** `400`, `401`, `403`, `404`, `410` and redirects from the host mean an expired address
  (the status is not documented): a fresh one is asked for, twice in a row at most. `429`, `503`
  and `509` wait as Graph's do and hold back the account's other requests; `408`, `500`, `502`,
  `504`, broken, short and silent answers (60 seconds without a byte; a whole transfer has no
  limit, from Graph neither) back off, never without a pause. Four tries in a row without a new byte end the call, and the partial is kept.
  Another length than the file's is refused before a byte is written, tried once more with a fresh
  address, then judged as above. `malwareDetected`, an item that is not a file, and a `403` of
  Graph's are `Refused`. A `404` for the content is `Gone` only with the proof above.
- **Limits.** Four transfers per account, counted apart from the four Graph requests, so long
  transfers cannot hold up delta; the limit is the session's, whoever starts them. Memory does not
  depend on the file's size. Less than 180 KiB in three minutes (writing, waits asked for, and waiting
  for a request slot or a new token not counted) ends the call as `Interrupted`, the partial kept: a host that sends a byte now and then
  is never silent and never done.
- **The caller's side.** `PartialFile` takes a plain `std::fs::File` and does it: reads it back after a
  restart, empties it and moves to its start when it cannot go on, and compares its length with
  `Downloaded::size`. Syncing and renaming stay the caller's. One version is started again at most
  three times (`MAX_RESTARTS`, for the engine to count); then the file is reported.
- **Checked live** (waiting for the test accounts): that our hash is Graph's for real files, the
  hosts on both drive types against the rule, which form each drive type answers with, which files
  are `AsServed`, ranges and whether `ETag` is strong, whether delta
  and the item have the same tags, and what a missing item and a missing drive are answered with
  (`live_downloads_match_graphs_hash_and_resume`, `live_one_item_is_there_or_gone`). Not covered by
  a live test: the status of an expired address and the answer for malware.

**Writing to the drive** (`crates/onedrive`, `Graph::{create_folder, relocate, set_modified, recycle,
start_upload, continue_upload, cancel_upload, upload_small}`, decided 2026-12-22 for M4). Contract,
read that day: driveItem
[createUploadSession](https://learn.microsoft.com/graph/api/driveitem-createuploadsession),
[put content](https://learn.microsoft.com/graph/api/driveitem-put-content),
[create folder](https://learn.microsoft.com/graph/api/driveitem-post-children),
[update](https://learn.microsoft.com/graph/api/driveitem-update),
[move](https://learn.microsoft.com/graph/api/driveitem-move),
[delete](https://learn.microsoft.com/graph/api/driveitem-delete) and the
[OneDrive error codes](https://learn.microsoft.com/onedrive/developer/rest-api/concepts/errors).
- **No blind write.** What is new is sent with `conflictBehavior=fail` (the default for a `PUT` is
  `replace`, so it is always said); what exists is changed only with `If-Match`: the `cTag` for
  content, when we know it, because public reports show the `eTag` moving by itself shortly after an
  upload ([#800](https://github.com/OneDrive/onedrive-api-docs/issues/800)); the `eTag` for a name, a
  place, a time and a delete. A weak tag (`W/"…"`) counts as none: it never matches in `If-Match`
  (RFC 9110 §13.1.1). When a session is refused although the item still has the content we knew
  (size and QuickXorHash), it is asked for once more with the `eTag` just read.
- **Every non-empty file goes through an upload session**, small ones too. Graph documents
  `If-Match`, the conflict behaviour and the file's time for the session, and documents neither of
  the first two for `PUT …/content`. `upload_small` (`PUT`, up to Graph's 250 MB) is for empty files,
  which no session takes, and for a session whose address cannot be used. It sends both conditions
  anyway, reads the file while it sends it, and holds back the last 64 KiB until the connection took
  everything before them, the content's hash is right and the drive has been looked at again;
  otherwise it breaks the request off, and a request without its promised length makes no file.
  **Its window is larger than a session's** (2026-12-22): "took" means the HTTP library and the
  kernel's socket buffer, not the server. What waits there (some 400 KiB in the library over
  HTTP/1.1, 1 MiB over HTTP/2; up to the third value of `net.ipv4.tcp_wmem`, usually 4 MiB, in the
  socket) goes out after the look, before the last bytes: moments on a fast connection, a minute or
  more on a very slow one. The pieces of the last 2 MiB are 64 KiB each, so that no large one adds
  to it. A change made elsewhere in that time could be replaced if the service does not honour
  `If-Match` here, which the live tests ask; the replaced version stays in the version history.
- **A session whose answer never came leaves an empty file** (2026-12-31, seen on a work account when the daemon was killed while
  it asked for one). The service makes a file of 0 bytes with the session, refuses the name to every other session, and lists
  that file only minutes later. Nobody knows the address of the session, so nobody can end it. Two things follow. When a name is
  taken and the folder shows nothing of that name, a file of up to 250 MB goes without a session, which replaces nothing either.
  And the record kept of the upload tells whose the empty file is once it shows: it becomes the item of the file here, whose
  content goes up as its next version, with `If-Match`. It is no conflict. Should it be somebody's own empty file of that name,
  it gets the content too, and nothing is lost by that.
- **Parts** are 10 MiB (32 × 320 KiB; Graph allows less than 60 MiB): what is held in memory and
  what a broken connection sends again; half as large after a part timed out, down to 320 KiB,
  within one call of `continue_upload` only: the next call begins with 10 MiB again. Where a
  restarted upload goes on is the server's to say (`nextExpectedRanges`). An account sends at most
  four parts at a time, apart from its four slots for other Graph requests. Every answer with a new
  `expirationDateTime` moves the record's `expires`, so a long upload keeps its live session.
- **The request that makes the file goes out right after a look at the drive.** For new content the
  item is read once more, because Graph does not say that `If-Match` is checked again at the end.
  The place in the queue is taken before that look; nothing waits or repeats after it, and a `429` or
  `503` means looking again (corrected 2026-12-22 after review: it could be 20 minutes old). It is a
  last part of 320 KiB at most, and on work and school drives (`deferCommit`) an empty `POST` after
  it. **What remains:** a change made elsewhere during that one short request could be replaced;
  OneDrive then keeps it in the file's version history.
- **`deferCommit` on personal drives is not used** (2026-12-22). Graph's page says the empty `POST` is
  "currently only supported on OneDrive for Business and SharePoint", and for personal drives points
  to a `PUT` with `@microsoft.graph.sourceUrl` (its example 7, "handle upload errors"). The strongest
  reason against it is its address: the **parent's path** with the file's name in the body, and no
  form by the item's id, so after a rename elsewhere the content could go to another file. The page
  also does not say whether `If-Match` is compared with the parent or with the file. Compared with the
  parent, the file's tag would most likely not match, and the commit would fail safely; but the call
  needs `conflictBehavior=replace`, so we want to have seen it. The live test
  `live_a_deferred_session_makes_no_file_before_its_commit` asks the service; until then personal
  drives keep the short last part. A new file needs neither: the page documents that a name taken
  meanwhile stops the last part.
- **One session, one content** (2026-12-22, after review). The address is stored with an
  `UploadRecord`: drive, target, size and hash, the hash of the beginning the server has, and the hash
  up to the end of the part on its way, stored before that part goes out. A session goes on only when
  the server stands at one of those two places and the local file has that beginning; otherwise it is
  ended and the upload starts again (`StartAgain`). The same end comes when a part is answered `416`
  (the server holds what this run did not send), and when the file changed between two tries to send
  the same part, since the first one may still arrive. The session object is changed by the call and
  cannot be copied, so no old state of it is used twice. Within a run the hash is of the bytes that were
  sent, not of what the file holds by then. So neither a file saved during its upload
  (`LocalChanged`) nor another file can become a mix.
- **Ends that are not the end.** `Locked` and `QuotaFull` keep the session (`UploadEnd::Later`: keep the
  address, continue later). When every byte was sent and the server then fails or wants nothing more,
  the drive is asked four times with back-off before the session is given up.
- **Lost answers.** A write is never sent again by itself after its answer was lost: the drive is
  asked what it shows. Nothing is marked on the server; each operation is recognised by its own
  condition: the same call with the same parameters does the work, finds it done (`AlreadyThere`,
  `AlreadyGone`), or finds something else and refuses. So the engine records the operation before it
  sends it (place and name or id, the known version, size and hash) and after a crash makes the same
  call again. A file that somebody else gave the same name and the same content counts as ours, which
  loses nothing.
- **Answers are checked:** id, folder, name, and size and hash. `Misplaced` is an item that is not what
  was asked for (the `v1.0.0` report above); it is left alone and is not recorded as uploaded.
- **`Altered` is a finished upload** (corrected 2026-12-22 after review; SharePoint writes into Office
  files, [#935](https://github.com/OneDrive/onedrive-api-docs/issues/935)). The engine records it as
  synced: **the returned item is the remote side of the base, the file that was sent (its size and
  hash) is the local side**, and nothing is transferred until one side differs from what is recorded
  for it. The base therefore holds two contents for such a file, and says that it is one
  (`BaseItem::altered`): an edit of it is a newer version, where an edit of a file OneDrive *serves*
  otherwise becomes a file of its own. Treated as a failure it would end in
  a new conflict copy with every cycle. It is said only of the version the upload itself made: from
  the server's own answer, or from the item read again while it still has a tag of that answer. Other
  content found by reading again is somebody's later edit, and is `Changed` or `NameTaken`. Where no
  answer has a hash the sizes have to do, but never for an item that no longer has a tag the answer
  gave: that is not known to be ours.
- **A rename, a move or a time says nothing about content.** `Relocated::Done` and `AlreadyThere` mean
  that the item holds the known version's content. `OtherContent` means that this is not known:
  record the name and folder, never the content; it is a change made in the drive.
- **Moving onto a taken name:** Graph documents the refusal for new items, not for `PATCH`, so the
  destination is looked up first, and again after every wait: like the last part, the `PATCH` has its
  turn (two at a time for an account, apart from the other slots) since before the looks, and is
  never repeated without them. The live test `live_a_rename_onto_a_taken_name_is_refused_by_the_service`
  asks the service.
- **Deleting is `DELETE` with `If-Match`**, which Graph documents as moving to the recycle bin; the
  crate has no call for `permanentDelete`. Recycling a folder takes everything in it, and a
  folder's tags are not known to change with all of that, so the engine looks at the folder's content
  first (§6). Gone is said on `Graph::item`'s proof alone. `ParentGone` deletes
  nothing: a root whose id changed gives it too, so the engine reads the drive's changes first.
- **The upload address is a right to write without signing in** (`UploadUrl`). It is sent no access
  token (Graph's page: it may cause a `401`; the one exception is below), never logged, and no error holds it or its host's text. It is stored only in the
  state database (0600, `secure_delete`), with its upload, before the first part is sent; it is
  deleted when the upload ends in any way or the expiry Graph gave has passed. Each use checks it:
  `https`, no port, no user name, and a host under `1drv.com`, `onedrive.com`,
  `microsoftpersonalcontent.com` or `sharepoint.com`. A list, unlike for downloads, because the
  user's files go there; an unknown host gets nothing (`NoSession`), and small files still
  go through Graph.
- **A token for SharePoint's upload addresses** (2026-12-22, waiting for live tests;
  `src/sharepoint.rs`). Microsoft
  [announced on 2026-10-08](https://devblogs.microsoft.com/microsoft365dev/pre-authenticated-tempauth-urls-are-retiring-move-to-microsoft-entra-id-tokens-before-april-1-2027/)
  that from 1 April 2027 SharePoint's addresses carry no `tempauth`, and every part then needs an Entra
  token whose audience is the address's host. An administrator can switch the old way off
  [today](https://learn.microsoft.com/powershell/module/microsoft.online.sharepoint.powershell/set-spotenantpreauthsettings).
  - **When:** only for an address without `tempauth`, or one that answered `401`. An address that opens by
    itself still gets no token, so nothing changes where uploads work today.
  - **Where to:** `https`, no port, exactly one label under `sharepoint.com`, and neither the drive nor
    the account a personal one. The token is asked for that host by name and kept under it, so
    another host never gets it; redirects are not followed. Not the national clouds: we do not sign in
    to them.
  - **How:** the account's refresh token, asked for `https://{host}/MyFiles.Write`.
    [Microsoft's page](https://learn.microsoft.com/entra/identity-platform/refresh-tokens) says one is
    not tied to a resource. The answer takes the same path as any refresh: the ID token must name the
    account, and a rotated refresh token is handed over before it is used. The requests for tokens of one
    account go one after the other, whatever they are for, so that each has the newest refresh token.
    Whoever has a token that is still good does not wait for them (2026-12-29): a slow answer for SharePoint
    does not hold up Graph. One that is due to be renewed, or that was refused, waits. The
    access token is in memory only, renewed before it expires and once after a `401`, and gone when
    the session stops. A new session gets its token before anything of the file is read, and the request
    that makes the file before the look at the drive; after a `401` it looks again.
  - **The engine keeps what is in the way of a large file** (`Refusal::UploadPermission`, `Issue::uploads`), after a restart too, so that the window can
    offer the way out that fits. An issue of an earlier version has none.
  - **Refused:** `Error::UploadPermission` says what is in the way: not agreed to, an administrator's
    approval, not in the app registration, or blocked by the organisation, which is also said when it has
    no SharePoint (AADSTS500011, 500014, 650052). It never ends the sign-in; an
    answer that could mean the whole sign-in ended (`invalid_grant`) is settled by a refresh for Graph. It is
    remembered for an hour or until `refresh_now`. Files up to 250 MB still go through Graph in one
    request (`NoSession`), after one look at the drive and no wait; a larger one returns the error. Which
    refusal Microsoft gives for a permission that is not registered is not documented; it may be the one
    for "not agreed to".
  - **SharePoint does not take the token** (2026-12-29). A `403` to it is not the last word: Graph let the
    account make the session, and its permission can do more, so small files go through Graph, whose own
    `403` counts, and a larger one returns `UploadPermission` (`Blocked`, with the status). It may be about
    one place, so it is not remembered. A `401` to two tokens is the same error for a new session, and is
    remembered for the host when no request of that session was accepted.
  - **When a new session is worth a try** a large file gets `NoSession` instead of the error, which would keep
    it on the old address: when a `tempauth` opened before and only aged, and when a session from before a
    restart answers `401` to two tokens. A new session that opens no better then gives the error, so a file
    never fails again and again without a reason.
  - **Asking for the permission** (2026-12-31) is a sign-in of its own as the same account
    (`start_browser_sign_in_for_uploads`), in the browser alone; the ordinary one does not ask. One request to
    `/authorize` may ask for [several resources](https://learn.microsoft.com/entra/identity-platform/v2-oauth2-auth-code-flow#request-an-authorization-code),
    while one for tokens is for a single one: the code is exchanged for Graph's tokens as always, and SharePoint's
    comes from the refresh token. As no host is known then, SharePoint is named by its application id,
    `00000003-0000-0ff1-ce00-000000000000/MyFiles.Write`, also in the administrator's address
    (`TenantId::uploads_consent_address`). **To be seen live:** that Microsoft takes this name. The app registration has to list the permission.
  - **No device code for a permission** (2026-12-31), neither this one nor the one for sites. `BeginPermission` has no way to
    name it, on a machine without a browser the address is opened elsewhere and the one it ended at pasted back, and Microsoft's page does not say
    that a device code takes two resources.
- **Names** (`check_name`, `path_fits`): what OneDrive refuses and Linux allows, from Microsoft's
  [restrictions page](https://support.microsoft.com/office/restrictions-and-limitations-in-onedrive-and-sharepoint-64883a5d-228e-48f5-b3d2-eb39e07630fa),
  each with a reason to show; refused before anything is sent. The 400 characters
  for a whole path are from the
  [SharePoint limits](https://learn.microsoft.com/office365/servicedescriptions/sharepoint-online-service-description/sharepoint-online-limits).
  `forms` is refused at the root of a library, that is directly in a work or school drive's root
  (`check_name_at_library_root`): the caller knows where the root is. The service's own refusal is typed too.
- **Times:** only `lastModifiedDateTime` is sent; Linux's birth time is not the document's.
- **Checked live** (`crates/onedrive/tests/live/writing.rs`, waiting for the test accounts): that both
  tags are accepted by each call; that `PUT …/content` honours the two conditions Graph does not
  document; whether making a session moves the tags and whether its end checks `If-Match`; what commits a
  deferred session; whether a `PATCH` onto a taken name is refused; names like
  `v1.0.0`; that our hash is the service's.

**Later:** Dropbox, Box, Nextcloud/WebDAV, others, each as one more `Remote`.

### SharePoint libraries (designed 2026-12-31)

A document library of a SharePoint site as a folder on the computer, with the safety, the files on demand and the
choice of folders the user's own drive has. What is said of Microsoft here was read in its documentation on
2026-12-31, but for what is marked "to be seen live". `crates/onedrive/src/sites.rs`, `columns.rs` and `write/check_in.rs` are written with their tests against made-up answers. In the core, `libraries.rs` has the records, `live.rs` what runs, and
`sites.rs` finding, adding and ending one; the D-Bus interface and the command line have calls and commands for them (§4). What the
engine finds out of whether a library takes changes is kept in its record and given back at the next start (`syncing/writing.rs`), and
what the library wants filled in is asked before the first engine that writes starts. "Try again" is written into the record too, until
an upload answers it, so that a restart does not lose it. When a library is synced no more, or gets another folder, its files are given
their write permission back before the database that knows of them goes (`give_writing_back` of the engine). A library that is gone stays among
the account file's `leaving_folders` (`gives_back`) with its database until that is done, so a computer that is switched off meanwhile goes
on at its next start, and a disk that is not there is waited for. The same is done before the same folder is merged anew, which makes the
database forget it, and for every library before the programs are removed; a new database is told that the files of a library that takes
no changes may have none. Only when a library gets another folder while the disk of the one before
is away do those files stay read-only.

**Permissions.** Syncing a library needs none that an account does not have. `Files.ReadWrite.All` opens "all files the
signed-in user can access" ([reference](https://learn.microsoft.com/graph/permissions-reference#filesreadwriteall)),
and the pages of [delta](https://learn.microsoft.com/graph/api/driveitem-delta) and of a
[site's libraries](https://learn.microsoft.com/graph/api/drive-list) name it as enough. Only **finding a site** needs
more:

| To do | Least permission, for work and school | Asked for |
| --- | --- | --- |
| Sync a library; its name; a site's libraries | `Files.Read` or `Files.ReadWrite` | nothing: the account has `Files.ReadWrite.All` |
| Open the pasted address of a library or a folder in it ([shares](https://learn.microsoft.com/graph/api/shares-get)) | `Files.ReadWrite` | nothing |
| [Followed sites](https://learn.microsoft.com/graph/api/sites-list-followed), [search](https://learn.microsoft.com/graph/api/site-search), [a site by its address](https://learn.microsoft.com/graph/api/site-getbypath) | `Sites.Read.All` | when the user first looks for a site |

- **`Sites.Read.All`, not `Sites.ReadWrite.All`** (decided 2026-12-31; it corrects "Scopes" above). It is the least for
  all three, and writing goes through `Files.ReadWrite.All`. The broader one would also open the lists of every site.
- **Not `Files.ReadWrite`**, which is for the user's own files and could not write to a library. **Not `Sites.Selected`**:
  an administrator must first name every site to the app
  ([Selected scopes](https://learn.microsoft.com/graph/permissions-selected-overview)), and the user could find none of them.
- **The ordinary sign-in stays word for word as it is.** The permission is asked for in a sign-in of its own (Microsoft's
  [incremental consent](https://learn.microsoft.com/entra/identity-platform/consent-types-developer)), as the same
  account, whose earlier sign-in is kept until the new one succeeded. It gives a second access token, in memory only, which is
  sent for these three questions and the one for a library's required columns alone. Microsoft may put the permission into the ordinary token as well; it is not relied on there. Were the permission taken back, the libraries that are synced go on.
- **An administrator.** By Microsoft's reference none of these needs one. But the consent setting Microsoft recommends, the
  [default of new organisations](https://learn.microsoft.com/entra/identity/enterprise-apps/manage-app-consent-policies),
  lets no user agree to `Files.ReadWrite.All` or `Sites.Read.All`. There the administrator approved Asya Drive for the
  sign-in already, and has to do so once more for this permission. The request to copy has an address of
  its own (`TenantId::sites_consent_address`,
  [v2 admin consent](https://learn.microsoft.com/entra/identity-platform/v2-admin-consent)), so that whoever only wants
  the ordinary sign-in is not shown more.
- **What the user is told:** "Your organisation has to approve looking for sites. Your files go on syncing. Send this
  request to your administrator, or paste the address of a library." The second way is always offered.
  A refusal is no trouble of the account: it stays signed in and nothing of its page changes.
- **Personal accounts** have no sites; for them the choice is not shown (`SitesProblem::PersonalAccount`).

**Finding a library.** The page shows the sites the user follows, a search field, and a field for an address.

- **Followed sites:** Microsoft notes a known issue with this list ("might return incorrect results"), so an empty one says "No
  followed sites here; search for one", never "You have no sites".
- **Search** covers the whole organisation, and SharePoint gives only what the user may see. The words are sent when
  the user pauses, not with every letter.
- **An address:** first as a library or a folder in it, without the permission; if it is none, as a site (`/sites/…`,
  `/teams/…`, or the organisation's root site). Only `https` on one label under `sharepoint.com` is accepted, and nothing is sent to the address
  itself. That `shares` takes the plain address of a library, and not only one made with "Share", is **to be seen live**.
  No `Prefer: redeemSharingLink` is sent: looking accepts nothing in the user's name.
  `library_at` also gives the folder the address leads to (for a file, the one it lies in), by its id and, to show, its path,
  so that only that folder starts chosen. A folder that Graph does not name is an error, never the whole library.
- **A site's libraries:** its drives of type `documentLibrary`. Those SharePoint keeps for itself stay hidden, as Graph
  leaves them out unless asked. An OneDrive of somebody else is no library.

**In our model: a library is a drive with a record of its own, below an account.**

- **The store can have several drives for one account already** (`drive`, `sync_root`, every table by `drive_key`). The rest
  cannot: `AccountRecord` has one identity with one `drive_id`, and the change feed, the host of the engine, the setup, the
  shelf, the journals and every call of the interface take *the* drive of an account.
- **Decided: each library gets a record with an id of its own, and with it a database, a feed, an engine, a folder,
  journals, issues and a safety stop of its own.** Only the session is its account's. The other way, several drives in one
  database, would put a drive beside the account in every one of those places, and one damaged database, one stop or one held
  engine would concern them all. This way what is proven for one drive stays as it is. The price is one more SQLite
  file and one more task for each library.
- **The record** names its account, the drive's id, the library's address and the two names shown; for a pasted address the
  site's name is the one in it, as its title would need the permission. The drive's id is what it *is*: a
  library with another id is another library, and a folder bound to one is never compared with another.
- **In the account file** (2026-12-31, format 7) libraries are a list of their own beside `accounts`, not accounts with a
  mark. So whatever goes through the accounts (signing in, the password store, the window's list, the limit of accounts) cannot take one
  for an account. Their ids are of the accounts' kind and never equal to one, so what goes by such an id works as
  it is: the state database, the journals, the queue of databases to delete, the folders to be moved back.
  - **Format 7 is written only while there is a library.** Without one the file stays of format 6, which version 1.0.0
    reads. With one, 1.0.0 stops at its start and leaves the file alone, as with every newer format. That is meant: it
    would drop the libraries, whose folders it doesn't know.
  - **Checked at every start:** the account is there and an organisation's; no library is there twice under it, and none is the
    account's own drive, as two engines would sync one drive; the address is one of a `sharepoint.com` host, as it is opened in the
    browser; titles have no character that hides itself or turns the text. A record that breaks a rule is dropped and the
    original file set aside; its folder is not touched and its database not queued. At most 1,000 are kept.
  - **With the account:** its removal takes its libraries out in the same write, and one that could not be written brings them back.
    A removal cut short is finished for them at the next start.
- **In memory a library is one more entry like an account's** (decided 2026-12-31, `crates/core/src/live.rs`), as nearly all of the core takes
  the id of an account and asks for its folder, tree, engine, issues and stop. The part both have is split off from `Live`, the state of an
  account in this run: id, name, folder, `paused`, `database_id`, `tree_notice`, `tree`, `sync`, `synced`, and the drive's id. A search by id
  finds both; a walk over the accounts finds accounts alone, and a walk over all folders (roots that must not overlap, files on
  demand, notices, the removal of the programs) is one of its own, so that each place says which it means. What only an account has stays
  with it: identity, client, sign-in, password store, storage, a replaced drive. The session of a library is its account's, with
  the library's drive id. It gets it when the account's check passed, and also while the account's own OneDrive is
  replaced by another, which is no matter of the library's.
- **Before each round of its change feed the library itself is asked for.** `403` or `404` is "no access" or "not found": the round
  ends there, nothing is read as a deletion, and it is tried again by itself. Every `403` is "no access" whatever its code, but for
  Graph's limits (`activityLimitReached`, `throttledRequest`, `tooManyRequests`) and a permission the app itself lacks (`Authorization_RequestDenied`), which are errors. A
  `200` says something only when it has the id that was asked for and a `driveType`: `documentLibrary` is the library, `personal` and
  `business` are "not found", and everything else is an error that ends the round and says nothing of the library.
- **What the record keeps besides** (2026-12-31): `writing`, whether an upload can reach it (not known until the first one; or
  why not), and `starts_with`, the folder that a pasted address or a shortcut led to, until the setup is finished. **Try again** for a read-only library sets
  `writing` back to "not known", so its next upload goes alone again. `read_only_since`, when it was found out that no change can reach
  it: from then until the user has read it (`DismissReadOnly`) it is news in the window, and one notification tells it (DESIGN §22.8).
- **Adding asks Graph for the library once more:** its names and address are never the caller's. It is written before it is started, and
  taken out again when that fails. The account having it already is an answer with its id, not an error.
- **What a caller was shown is kept for that caller** until it leaves the bus, in memory: how a list goes on, under a random word, so that
  no link of Graph's passes the interface; and the titles of the sites. A word is worth nothing to another caller, for another account or for
  another site. 64 lists and 2,000 titles are kept for each. A new question about sites ends the one before.
- **A refused permission is remembered for an hour;** looking again on the user's word renews the account's token, which forgets it.
- **What the sign-in for a permission was told counts for more** (2026-12-31). When it ends with "an administrator has to approve it"
  (AADSTS90094), the address to copy is that permission's own, and the account remembers it (`Approvals` in `live.rs`, in this run only): Microsoft
  may answer the next question without a browser with 65001, "nobody agreed to it", and the window would offer the same sign-in again and again. For
  sites, looking again on the user's word forgets it, as does a look that worked; for both, a sign-in for that permission that succeeded, and any ordinary one.
- **Requests** go through the account's one `Session`, so its four requests at a time and its throttle hold for
  all of its libraries together. Its own drive comes first.
- **The account's end:** signing out in the window removes the account, and its libraries with it, each as the account's own drive:
  their records go in the same write, their databases are deleted, every file on the computer stays, and what is online only leaves it.
  Stopping one library does the same for that one alone.
- **A sign-in that ended by itself** (Microsoft ended it, a password was changed, an administrator refused) is something else: the account
  stays, and its libraries wait for it with their records, folders and databases as they are. They go on once it is signed in again.
- **The folder** is `~/{organisation}/{site} - {library}` unless the user picks another. The rules of §6 hold; roots never
  overlap, and one library can't be synced twice under the same account.
- **The window** lists libraries below their account, each with a page like the account's own, without storage: a site's
  quota is not the user's.

**What is different from a OneDrive.**

- **Read-only libraries.** Microsoft's own client syncs a library
  [only downwards](https://support.microsoft.com/office/restrictions-and-limitations-in-onedrive-and-sharepoint-64883a5d-228e-48f5-b3d2-eb39e07630fa)
  when it requires check-out, has columns with validation, or shows drafts only to editors or approvers; it names
  required columns too. We do the same: such a library is **read-only here**. Its files are written without
  write permission, and nothing is uploaded, renamed or deleted there. A file changed here all the same is **never
  overwritten and never thrown away**: it stays, is reported, and the library's version comes beside it as a conflict copy.
  A file deleted here comes back.
  The planner has a mode of its own for it (`Mode::ReadOnly`): whatever the drive has in a synced folder is here, and what is only
  here, or was renamed or moved here, is told (`Reason::ReadOnly`). A file whose content may still be the synced one is hashed first,
  so that a program that only touched it makes no conflict.
  The write permission is a courtesy and no protection. It is taken from files that are as they were synced, never from the user's
  own, and given back to the owner of the file when the library takes changes again; a record made before the first file loses it, a
  downloaded one included (`write-permission`), makes both survive a crash, and stays while one could not be given back. A folder that cannot be read keeps no other file waiting: what
  was found gets it, and the record is over only after a look at everything, with a base that knows the files (2026-12-31). Until then a file
  counts as synced also when the library has one in its place. Also
  given back: to a file that becomes the user's own (the copy of a conflict, one the drive has no more), when files on demand are turned
  on, and by `give_writing_back` when the library is synced no more. Two places have none of it taken: Windows, whose read-only
  files hinder other programs in renaming and deleting, and files on demand, whose marks need the permission.
- **How it is known.** Required columns are in Graph (`columnDefinition.required`), for `Sites.Read.All`; without that
  permission they are "not known" (`Graph::required_columns`), and one that only a content type requires is not seen. Required check-out
  and approval are not: [`list`](https://learn.microsoft.com/graph/api/resources/list) has no field for them. So a library counts as
  "may be written" only until its first upload shows otherwise: an answer whose
  [`publication.level`](https://learn.microsoft.com/graph/api/resources/publicationfacet) is `checkout` means that
  [nobody else sees the file](https://support.microsoft.com/office/set-up-a-library-to-require-check-out-of-files-0c73792b-f727-4e19-a1f9-3173899e695b).
  Graph gives `publication` [only when asked](https://learn.microsoft.com/graph/api/resources/driveitem), so when the answer
  has none, `Graph::publication` asks for it.
  It is checked in once ([`POST …/checkin`](https://learn.microsoft.com/graph/api/driveitem-checkin), with the account's own permission), the library becomes read-only, and the user is told, also when the check-in was
  refused. So as long as nobody knows, one file goes at a time: the smallest new one first, so that the answer comes soon. One that
  changes while it is sent, or is refused, leaves its turn to the next; when all had theirs, nothing is tried for ten minutes.
  The engine knows three states (`Writes`): `Untried`, `Allowed` and `Never`. It shows the present one in `View::writes`; the core keeps it and
  gives it back at the next start. The upload is written down (`trial`) before the base learns of it, and so is each step after
  it, so a crash anywhere goes on with the same step: the file is asked for, checked in, told of, and only then is the matter over.
  "Read-only" stays in that record until an engine was started with `Never`, so an answer the core did not keep is not lost.
  **Only a new file that is said to be published proves a library** (2026-12-31). A new version may be checked out by hand, and is not
  checked in by us, since others may be at work on it: it is told, and the library stays `Untried`. An unknown level, or none, is no
  answer: the same file is asked about again, after a minute and then ever more rarely, every hour at least. Until then nothing else goes up,
  downloads go on, and after five times the user is told which file it is.
  A file that this account may not see any more gets no answer for good. After five times it is given up, and the next new file is tried in
  its place (2027-01-01): before, one such file kept everything else from being uploaded.
  **Check-out can be switched on later.** So `checkout` in any answer to the upload of a new file (`Wrote::CheckedOut`) counts, whatever
  was known before; and as no answer has to have it, the newest file is asked about after the first uploads of a start and then once a
  day. All new files of that moment are checked in; those of earlier that day may be checked out by hand by now, and are told: each is
  asked about once, 30 in a cycle, while the rest of the work goes on. What the service says of a refused check-in is in the issue's details and
  never in the log, as it may name a file or a site.
  "Try again" makes the library `Untried` once more; both sides are then merged first, so what was missing here meanwhile is not
  deleted there. The core writes the wish down and gives it to the next engine (`Settings::tries_writing_again`): without it, an engine
  that starts could not tell the wish from an answer the core had not kept, and would say `Never` again.
- **Read-only for this user, in whole or in places.** Graph has no field for it that every user may read. The first `403` to a write is
  `NoPermission`, as today, for that item: a name, or a kind of file, may be all that is refused. Only when a folder refused **two different new things** and took
  none in between, it counts as refusing all of them (2026-12-31). The issue is then the folder's alone (that of the library itself has an empty path),
  and what is new in it is not tried one by one. After an hour, and then ever more rarely, one thing is tried for all, one it has not refused yet
  if there is any; as soon as anything new is taken, the issue is over, and what was refused until then is told by itself and counts no more. A new version says nothing of the folder and does not wait for it.
  Renaming, moving and deleting stay a matter of the item, and wait while the folder does. When such a folder is synced no more, what it
  never took is only here, and the rest of it goes as from any other.
- **Access that is taken away must not look like a deletion.** What delta says of an item the user may no longer see is not
  documented, and may be `deleted`. For a library, an item reported deleted or missing is therefore asked for by its id before
  anything is removed here. A `403` is "no access": the local copy stays and is reported. Only `Gone` (§5, "One item") goes
  on, into the computer's trash and under the safety limit of a library (§6). SharePoint may answer `404` for both (**to be seen live**), so
  in a library **one `404` is no proof** (decided 2026-12-31): an item counts as gone when it was not found twice, with six hours or more in
  between. By then most changes of permissions, and most work on a site, are over. When it was not found first is in the journal
  (`not_found`), so a restart neither shortens nor begins that time again, and no wish of the user's shortens it; being found once ends
  it. Nothing is told meanwhile, as for nearly every item it is an ordinary deletion; only what the user edited, renamed or moved of it, or put into
  such a folder, is told as waiting (`Reason::Unseen`, 2026-12-31), since that does not go up for all these hours. Directly before anything goes, **every** item that would go
  is asked for once more, not only the folder that holds them, and then the library. A folder without access is told once, for all that is in it.
  When the library itself answers `403` or `404`, it stops, says so and deletes nothing.
  The feed's word is never enough here: of what the base has, only what the library answered as gone counts as deleted
  (`absence.rs`). An answer belongs to one absence, so it says nothing once the item was there again. "No access", and "it is there" of
  something that no list has, are asked again after a day, at each start, and when the user wants everything tried again. After the answers of a round, and after every
  hundred that something is not there, the library itself is asked for; if it does not open, those answers do not count.
- **Checked out by somebody else:** a write is refused as `Locked`; it waits, as today.
- **Versions.** Every upload makes one, if the library keeps versions. We delete none and
  promise none, since an owner can switch them off.
- **Office files change after the upload,** as SharePoint writes the library's properties into them. That is
  `Written::Altered` ("Writing to the drive"), and in a library it is the ordinary case, not the rare one. A file served otherwise than
  described is `Checked::AsServed`. No new rule is needed.
- **Names.** As on a work drive: `forms` is refused at a library's root, and the
  [400 characters](https://learn.microsoft.com/office365/servicedescriptions/sharepoint-online-service-description/sharepoint-online-limits)
  count the whole decoded path, in which the site and the library are longer than `Documents`: `path_fits` gets the
  library's own path. An organisation may forbid `#` and `%`; the service's refusal is typed already.
- **The recycle bin** is the site's, not the user's. A deleted item stays
  [93 days in all](https://support.microsoft.com/office/restore-deleted-items-from-the-site-collection-recycle-bin-5fa924ee-16d7-487b-9a0a-021b9062d14b):
  in the first stage, and once somebody empties that, for the rest of the time in the second, which only the site's administrators open. We delete
  into the first stage alone (`DELETE`) and never empty it. A deletion here is one for everybody on the site, so the safety stop's
  text for a library says "for everyone who uses this site", and the limit for deletions **there** is the same as elsewhere.
- **Size.** A library can hold 30 million items; Microsoft advises to sync at most 300,000 over all libraries. Before the
  first enumeration we only know that it may be large, so choosing folders is offered first, and beyond 300,000 items the page says that
  it will be slow. Nothing is refused for it.
- **Delta** is the same call on `/drives/{drive-id}`, with the same cursors and the same resync. No header for permissions
  is sent: `deltashowsharingchanges` needs `Sites.FullControl.All`.

**Shortcuts in the user's own drive** ("Add shortcut to OneDrive") stay what they are: shown, never entered, and no folder
takes their place (`ItemKind::Shortcut`). They name their target's drive and folder, so the window offers "Sync this library", with
that folder alone chosen. That needs no further permission. Removing the shortcut removes neither the library here nor anything in it, and adding a library makes no shortcut.

**Not in the first version,** and why:

- **Shortcuts as folders inside the user's own folder:** two drives in one tree, with moves between them that are a copy and
  a deletion. It would touch every rule of the planner.
- **One folder of a library as the root:** choosing folders gives the same, and a root that can be moved or deleted by others needs
  rules of its own.
- **Writing where columns are required or files are checked out:** it needs their values, and a form for them.
- **Moving files between two libraries as a move:** it is an upload, and a deletion once that is confirmed, so no moment
  is without a copy.
- **Folders others shared from their OneDrive,** the national clouds and SharePoint Server: other addresses and other rules.
- **Libraries with rights management** (IRM): what they serve is encrypted for one user. They are read-only, and `AsServed` keeps them safe; whether
  they can be recognised beforehand is to be seen live.

**To be seen live,** with a work account that has a test site: whether `followedSites`, `sites` and `drives` honour `$select`;
what `shares` says to a library's plain address; which refusal comes for a permission that was never agreed to; whether the ordinary token has `Sites.Read.All` too once it was
agreed to; whether `list/columns` says `required` of every column that is not read-only, as one without it is an error; what a
loss of access looks like in delta and by id; `publication` in the answer to an upload; whether `checkin` takes an empty comment, and what it
says where a required column is empty; and SharePoint's upload addresses, whose
host for a library is `{organisation}.sharepoint.com` and not `…-my…`.

**A token for uploads** ("A token for SharePoint's upload addresses" above): `MyFiles.Write` is by its name for the
user's own files. Microsoft's [file picker](https://learn.microsoft.com/onedrive/developer/controls/file-pickers) names it for writing to sites too.
Whether it opens an upload address of a library, or `AllSites.Write` is needed there, is to be seen live.
Until it is, the way of today holds: files up to 250 MB through Graph, and a larger one is reported.

## 6. The sync engine

- **Three trees:** the local tree, the remote tree and the **base**, the state both had at the
  last successful sync, kept in SQLite. Every decision compares each side with the base, never the
  two sides with each other, so a change and a deletion are always told apart.
- **Identity:** remote items by the provider's item id. Local files by (file system id, inode,
  birth time):
  - the file system id is `statfs`'s `f_fsid`, derived from the file system's UUID (and the
    subvolume on Btrfs), never `st_dev`, which Btrfs subvolumes and device mapper renumber between
    boots;
  - **XFS and F2FS** put the device number in `f_fsid` (found and checked on 2026-12-22: `fd10`
    became `fd70` when the disk came back as another device), so there it can change with a restart.
    Nothing on another file system is ever entered, so the id only matters for the root itself: on
    those two its marker (below) stands in for it, and every identity carries the id recorded when
    the root was bound;
  - the birth time (`statx` `STATX_BTIME`, on ext4, Btrfs and XFS) tells a reused inode from the
    old file: an inode with a new birth time is a new file. Where the file system gives no birth
    time, a reused inode is treated as a new file whenever its old path is gone, never as a move;
  - **an editor's save by rename** (write a temporary file, rename it over the original: vim, gedit,
    LibreOffice) gives the same path a new inode; it is an edit of that path, not a delete plus an
    upload, so OneDrive keeps the file's version history;
  - **hard links** share one inode; each path is its own file, and a shared inode never counts as
    a move while any of its paths still exists.
- **Plan, then act:** each cycle builds a plan (downloads, uploads, moves, deletes, conflicts),
  checks it against safety limits, then executes it step by step, recording each step so a crash
  or power cut resumes cleanly.
- **Safety limits:** if a cycle, with what was deleted in the 24 hours before it, would delete more
  than a threshold (a share of the files in the sync root, 30 % by default, or a fixed count, 500), it
  stops and asks the user. The user may
  change both, within 1–90 % and 1–10,000 files, never turn them off. A remote folder that
  suddenly looks empty is treated as a fault, not a mass deletion; so is a local sync folder that
  vanished (an unmounted disk). These two rules cannot be changed.
  - **What a library calls deleted has a much lower limit** (2026-12-31): more than 20 files in 24 hours, or any synced folder with a
    file in it, stops and asks, whatever limits the user chose. There a deletion and a permission that was taken away can look the same,
    also after both questions (§5, "SharePoint libraries"), and what goes from here is then lost to somebody who only lost the access. The
    stop says so (`Stop::may_be_hidden`): "deleted, or you may no longer see it". Deletions made here keep the user's limits.
  - **A crash forgets no deletion** (2026-12-31). Every entry is marked in the base before its file is deleted, and that is
    counted together with the end of the mark. When the base forgets a marked one for another reason, because the last cycle
    did not finish or its folder was left out in between, it counts as deleted too. Nobody knows then whether the deletion
    was made, and one too many only has the user asked sooner.
- **Rebinding a sync root** (a missing folder located again, or downloaded again): a folder is the
  same root only when its (file system id, inode, birth time) matches the stored one. Any other
  folder starts a fresh local base and is merged: nothing is deleted on either side, and files that
  differ become conflicts with both kept. Moving a root is one `renameat2(RENAME_NOREPLACE)` to a
  path that does not exist; across file systems or Btrfs subvolumes (`EXDEV`) it is refused.
- **Excluding a folder** (selective sync) removes only local items whose remote copy matches,
  checked by hash right before trashing; anything that exists only on this computer (skipped
  names, links, failed uploads) stays where it is and is reported. Unuploaded changes are uploaded
  first, and so are files that were never synced (2026-12-29); only what the provider will never take
  stays. What the user deletes here in an excluded folder deletes nothing on the provider, also when the
  folder is chosen again before the engine saw it ("The plan", below).
- **Undo windows:** a change the user can undo (for example excluding folders, resolving a conflict,
  removing a pattern, restoring the default safety limits) is held by the daemon until its grace
  period ends; it is cancelled, never committed, when the connection that made it drops, the daemon
  stops or the account signs out. A grace period of zero applies the change at once: the CLI uses
  it, since it exits right after the call.
- **Deletes are never final:** remote deletions go to the provider's recycle bin; local deletions
  go to the trash (§8). When moving to the trash fails (no usable trash directory on that mount,
  the Trash portal refuses), the file stays where it is and the user is told; it is never unlinked.
- **Check again right before acting:** between the scan and a step the user may save the file. So
  right before replacing or trashing, the target is checked again through its folder's fd against
  the base (file system id, inode, birth time, size, mtime); if it changed, the step becomes a
  conflict. A replacement uses `renameat2(RENAME_EXCHANGE)`, and the file swapped out is compared
  with the base and kept as the conflict copy if it differs; a new file uses `RENAME_NOREPLACE`.
- **Conflicts keep both:** when both sides changed, the remote version keeps the name and the local
  one is renamed with "(conflict, <device>, <date>)", and the user is told.
- **Atomic writes:** downloads go to a temporary file in the same folder and are renamed into place
  after the hash matches. Replacing a file keeps its local permission bits (OneDrive has none)
  except setuid, setgid and sticky, which are always cleared; a new file is created 0666 and a new
  folder 0777, both masked by the umask, never executable; a new sync root itself is created 0700.
  Temporary files are named in a pattern no synced name can take (it is always skipped, and a remote
  name matching it cannot sync); they are recorded in the engine's journal, and only recorded ones
  whose identity still matches are ever unlinked: they are ours, never the user's.
- **Ignoring is never a deletion:** a newly skipped pattern takes the matching items out of the
  base on both sides and deletes nothing anywhere; removing a pattern makes them sync again. Items
  that come back with no base are matched by hash: identical files are linked again without a
  copy, and only real differences become conflicts.
  Patterns are at most 1,024 bytes each and 1,000 in all, match in linear time (`globset`) and are
  written through a TOML serialiser.
- **A question is open until its answer was carried out** (2026-12-29). What a stop asked about is written down
  (`asked`, in the engine's journal) before anything else is done, for both sides, also while only the stop of one
  is shown. The planner gets it (`Options::asked`), and none of it is deleted without an answer: a day that
  passed, a smaller number, a restart and an answer that was lost change nothing about that.
  - It is over for a file when that would not be deleted any more and nothing of the answer is left to do for it
    (`Plan::still_asked`), in a cycle that saw both sides whole and had no question for the drive. The answer ends
    with it: a file that came back and is deleted again is a new deletion. When it is over for all of them the
    count of the last 24 hours begins anew, and only where the user answered. An answer that can be carried out
    in part, as when the trash does not take one file, leaves the rest open. Files that went after the stop was
    shown are asked about by a stop of their own.
  - What was decided about a file ends as soon as a plan sees it on both sides (`Plan::came_back`), also while
    another folder cannot be looked at. If it goes again before the question is over, it is asked about again.
  - **A damaged journal** loses no question. When it was set aside as a whole, or a line of a question cannot be
    read, the journal says that the questions are unknown (`questions_unknown`): every file of the base counts as
    asked about, on both sides, so that any deletion is a question, however few there are. The first plan that is
    certain shows what is left, and only then the mark goes, in one transaction with what is left. Every new
    journal begins with the mark, so one that was deleted by hand is treated like a damaged one. At a first start
    the base has no file, so nothing can have been asked about, and the mark goes at once: the base tells the two
    apart, not the journal.
  - When changes only come from the drive from now on, the questions about deletions there end: none of them can be
    done. What is missing here when it goes both ways again comes back.
  - An answer that comes while a plan is being made makes that plan out of date: nothing of it is done, and
    another is made. So does one for a document whose page was deleted here; if the plan is under way already, the
    document is looked up once more right before it goes.
  - **Other choices in the meantime** are taken, and the later word holds. "Keep only this" needs both versions as
    the user saw them, on the drive too, so for a file that is deleted there it is refused as changed; one that came
    back is not under the earlier answer any more. In a folder that is left out after "bring them back", the files
    go up into it first and then leave this computer, as everything that is only here does; in one left out after
    "delete them on OneDrive too", what is missing here is no deletion any more and stays on the drive.
  - **What is deleted without a question:** what is below the limits and in no open question; the uploaded copy
    of a conflict the user decided; what is in a folder the user left out, which stays on the drive; and
    temporary files of ours. A document goes only by an answer.
- **Approvals name what was shown:** a safety stop's file set is frozen when it is raised, and it
  carries an id that changes only when that set or the limits change; approving it covers only the
  listed items, and deletions that arrive later wait for the next cycle and are checked against
  the limits again. A conflict carries a generation, compared when the user chooses, when the Undo window
  ends and right before each step ("Conflicts", below).
- **Symlink-safe file operations:** every operation is relative to an open fd of the sync root
  (`openat2` with `RESOLVE_BENEATH | RESOLVE_NO_SYMLINKS`, `renameat2`, `unlinkat`); temporary
  files are created with `O_CREAT | O_EXCL | O_NOFOLLOW`. A folder swapped for a symbolic link
  between the scan and a write cannot send the write outside the root. Local paths are built by
  joining checked single components under the root, never from a remote path string.
- **Ignored files:** temporary and lock files of common editors, and a user-editable ignore list.
- **Names one side cannot hold** are reported, never silently changed or dropped:
  - from Linux to the provider: names that are not valid UTF-8; names that differ only in case
    (Linux keeps both, OneDrive cannot); what OneDrive forbids, from Microsoft's "Restrictions and
    limitations in OneDrive and SharePoint" (checked against that page when implemented): the
    characters `" * : < > ? / \ |`, leading or trailing spaces, reserved names such as `CON`,
    `PRN`, `AUX`, `NUL`, `COM0`–`COM9`, `LPT0`–`LPT9`, `.lock`, `desktop.ini`, names starting
    with `~$`, `_vti_` in a name;
  - from the provider to Linux: a name that is empty, `.` or `..`, or contains `/` (Google Drive
    allows it) or NUL; a name longer than 255 bytes in UTF-8 (OneDrive counts 255 UTF-16 units, so
    CJK names overflow); a path longer than `PATH_MAX`;
  - symbolic links (not followed, not uploaded), sockets, FIFOs and device files (skipped).

### The plan

`crates/sync` (`asya-drive-sync`, decided and built 2026-12-22) is the planner: pure code without I/O
that takes the three trees and gives a plan. The executor is M3's and M4's. The case table
(`crates/sync/tests/cases.txt`) has the plan for every pair of changes; these are the rules behind it.

- **What is one item.** On the drive the id decides. Here a file's **place** comes before its identity,
  so an editor that saves by renaming and keeps the old file as a backup has edited the file. A
  synced file that was moved over another is a move, and the other one was deleted. A
  folder's **identity** comes before its place. What is left on both sides at one place becomes one
  item, by content for files. Without birth times nothing is taken for a move.
- **A change wins over a deletion:** an edit, a rename or a move brings the item back on the other
  side, also a move of the folder it is in. Name and folder are two changes: each comes from the side
  that made it, from the drive when both did. Two folders moved into each other follow the drive.
- **A folder goes only when everything in it goes.** The plan lists what it expects inside. A file last
  synced in it that lives elsewhere now is moved out first; one that is held back or not answered for
  keeps the folder. So does what does not sync (a link, a skipped file, a package on the drive): the
  folder then stays here and is reported, or comes back here when it was deleted here.
- **Only proof deletes.** On the drive: this very item listed as deleted, or a `404` when asked by id;
  for one that is merely not listed the plan asks. Here: absent from a scan in which **every** folder was
  read completely, since what is missing in one folder may have been moved to one that was not
  read. A folder on the root's own file system that is too deep to be read therefore holds back every
  deletion. A link, another disk or a skipped item in its place is no deletion either: the base forgets
  the item. Whatever cannot be told (two items synced with one file, or without birth times a
  file whose number is elsewhere while the drive has not answered) is forgotten, not deleted. Of
  hard links whose names are gone, each item takes a name nobody has, and only what is left over was
  deleted. An entry here with the deleted item's identity must be another item of the base by the time of
  the deletion: another hard link, or without birth times a renamed file, which is uploaded first. While
  there is one that is no item, such as a file renamed to what the drive cannot hold, the item stays on
  the drive. When something new needs that item's name there, which would wait for ever (`a` renamed to
  `A`), the item is forgotten and the two are compared as new.
- **The limits count deleted files,** not moves and not folders, on each side by itself:
  - what this plan deletes, and what it would once the drive or a hash answers. Those are asked about
    first, so a mass deletion cannot pass bit by bit;
  - what Asya Drive deleted there in the **last 24 hours** (`Lately`, from the state database). A folder
    emptied slowly, or a feed that tells it in pages, comes as many small plans, each below the limit.
    A day holds the whole of such an event, a night and its morning too; a longer one would add up
    ordinary tidying until it stops people.
    The share is taken of the files there were before those deletions. The user's answer to a stop
    begins the count of its side anew, once it was carried out;
  - copies that leave because somebody moved them on the drive into a folder that is not synced here.
    A folder the **user** excluded does not count: that was the choice itself.

  A stop withholds the **whole** plan. A drive folder with nothing in it stops the plan whatever was
  approved, and only "bring back" is offered.
- **Excluded folders** give up only what is in them **here**. A file or folder the user moved out of one
  is moved out on the drive too, with its edits (in download-only it stays and is reported), and one
  that was moved out on the drive is followed here. Only the folder in the base tells what was moved
  out from what is still inside, so (2026-12-29) the folder leaves the base **after** all of it has its
  new place there. What cannot follow (download-only, a name the drive cannot hold or that is taken)
  leaves the base before the folder, and is a new file here from then on; its old copy stays on the drive.
  An item whose folder the base does not have is never trashed for being in an excluded one.
- **New things in an excluded folder go up first** (2026-12-29), into the folder on the drive that is left out
  here, and only when the base has them does the copy here go, with the same check of its hash as any other. A
  name that is taken there gets the conflict name. What only waits (offline, no space, locked, open in a program)
  keeps the folder. What the drive will not take as it is stays: a name, a link, a page the user changed, a file it
  refused (`Options::refused`, from the engine's issues and only for the version that was refused). Then the folder
  leaves the base in one step with all that stays in it (`Forget` with `remove`), and what stays is reported until the
  user moves it or chooses the folder again. The engine tells the end once, with the number of files that stayed
  (`Done::RemovedHere`). In download-only nothing goes up, and what is new stays.
- **What went missing in an excluded folder is no deletion** (2026-12-29). While no engine runs, nobody sees the
  difference between a folder that was taken away by its exclusion and one that is gone: a folder left out, deleted
  here and chosen again would be deleted on the drive. So the state database notes each folder that comes back,
  in the transaction that stores the choice (`returned_folder`, with the tree's revision). Before it plans, the engine
  looks at everything, and the base forgets what is missing in the folders that came back and in those that are left
  out (`not_deleted`): in them by the base, or by the drive as it is now. Then the note goes. In a scan that was not
  whole nothing counts as missing, and the note stays; a folder chosen again after the scan began waits for the next
  one. Missing files come again, and nobody is asked about a missing page of a Google document. The price: a
  deletion made shortly before the folder was left out, and not seen by then, is not carried out either.
  The limit: only the folder in the base, or on the drive as it is now, says that something was in such a
  folder. What the base has elsewhere, was moved here into the folder while no engine ran and was deleted there,
  is missing at its old place like any deleted file, and goes to the drive's bin, under the limits. A case pins that.
  What the user moved **out** of a folder the base forgot stays where they put it, and is moved there on the drive.
- **An excluded file the drive gives no hash of** (2026-12-29) cannot be compared, so it stays. Many drives give the
  hash a little later: the engine looks again (`Options::awaits_hashes`) for more than five cycles and at least ten
  minutes, both (`wait.rs`: cycles can follow each other within a second), and only then the file is told, with a reason of its own (`NoHash`), as it isn't true that it is only here. It goes once a hash comes.
  A file that joins, as with a second folder, begins the wait anew for all of them, once. Only a cycle counts
  before which the change feed was read, and that did not end because the drive couldn't be reached; of the time
  between two of them at most two minutes do. Meanwhile the feed is asked for once a minute.
- **In download-only** what stays of an excluded folder is told by name in every cycle too, as a group of its own
  (`stays_here`), since no upload is going to change it.
- **Content.** A missing hash is unknown: both versions are fetched and compared, and only a
  difference makes a conflict copy. A file that is unreadable or being written waits. Files the drive
  serves otherwise than it describes (§5, `AsServed`) have two hashes in the base; the local file is
  compared with the one served, the remote item with the one described. An edit of such a file here
  becomes a conflict copy, and excluding its folder leaves it here. A file SharePoint changed after
  we sent it is a remote change: one download, then rest. After a resync that uploads differences it is
  a conflict copy, because then nothing tells which side is older.
- **Names.** When two items want one name, the drive's keeps it and the other gets the conflict name,
  then ", 2" and so on. When a side cannot hold a name, or could not tell it from another's (case),
  the item stays where it is on both sides and is reported; its content still syncs. A name held by
  an item that may be gone or not is asked about, and by one that is held back it is reported. A
  conflict name fits the path limit, and an item that has one for the wanted name keeps it: a new one
  with every plan would never end. A swap goes through a name of ours, "(moving 1)", written into the
  base before it is given.
- **Order.** Steps that do not wait for each other (`Step::after`) may run in any order. A folder moves
  only after the steps whose paths go through it. A place is recorded only after its folder's, and
  only after the item that had it was forgotten, so at every moment the base is a tree with one item at
  a place. What one side could not follow is moved on neither.
- **Download-only** (M3) uses the same rules without any step on the drive. What was moved here keeps
  its place when the drive's name for it is taken here, and what is in the way is reported.
- **A plan is never resumed.** After a crash, or a step that found something else, the next plan is made
  from what is there. What was done but not recorded looks as if both sides had made the same change,
  which only needs recording. Five things are therefore written **before** a step acts:
  - for a conflict, that the base forgets the item: both versions count as new, and both stay;
  - for an upload over an item, and for a download when the synced file is still here under another
    name, which file the item is now (`Adopt`). It never forgets the item: a step that then fails
    leaves everything as it was. An upload also gives up the old content's hash, for once it has begun,
    whoever puts the old content back made a new version;
  - a name of ours;
  - the mark that Asya Drive itself is deleting an item on one side. Without it, a file brought back after
    such a crash would be deleted a second time. A step that did nothing takes it back;
  - a temporary file.

  When the database cannot be written the plan ends.
- **Checks belong to the step** (`Step::checks`), and the executor makes them right before it acts.
- **Tests:** a simulation with a small disk and drive (a feed that leaves things out, moves during a
  listing, new ids, a lost database, disks without birth times, hard links, unreadable and too deep
  folders, refused steps, crashes at every point of a step) runs the steps in any order they allow. It
  checks after each that no content is lost, that nothing is deleted that the other side still has, that
  only what was in an excluded folder goes with it, that nothing the user deleted in an excluded folder is
  deleted on the drive, and that the base is a tree, counts the deletions for itself, and sees at the end that both sides agree
  or that every difference was reported. Faults planted on purpose show that it notices them. It runs as a property test and as a fuzz target.
- **Measured** (2026-12-22, release build, 500,000 items, a busy desktop): a plan takes 0.7 to 1.9 s and
  60 to 230 MiB besides the trees; the trees themselves take 380 to 680 MiB. They are only held while
  planning, but that is too much for a small machine: ROADMAP, M4.

### The engine

`crates/engine` (`asya-drive-engine`, begun 2026-12-22 with M3) joins the pieces and syncs one folder. It
knows no Qt and no D-Bus; the daemon hosts it through `crates/core`.

- **One thread for each root, and only that thread** touches the user's files and the base, so the order
  of writes below is the order of the code and a root has one cycle at a time. Requests to the drive
  run on the daemon's runtime and report back by message. Every wait of the thread is a wait for a
  message, and every request is given up when it should stop; a scan and a hash look for that between
  two items. After a stop everything it owned is back or recorded. Of a plan's steps only what waits for
  the drive (four at a time) runs beside each other; what changes the folder is done one after the other.
- **The cycle:** the tree is settled (else wait for the feed) → open the root → finish what a crash
  left → answer the drive's open questions → scan → plan → answer the plan's questions and plan again
  → stops are shown → steps → close the root. A cycle that did something is followed by another, until
  one plans nothing. One that only found checks failing waits 1 s, then twice as long, at most a
  minute. The next comes with new changes of the feed, a report of the watcher, a request, or an hour
  later.
- **A long plan is cut short for news** (2026-12-30, from the first sync of a real drive: 98 GB, during which
  nothing else would have been synced for hours). When somebody else than the engine changes something here,
  a plan that has run for 10 s ends (twice as long after every cut, at most 2 min, until a plan comes to its
  end); for a change on the drive after 5 min, since the feed also tells of the engine's own changes. What is
  on its way stops where it can go on, and the next plan has both the news and the rest. In between the window
  shows what it showed. It is no failed cycle: the round ends as after any other. Of the four requests at a
  time, transfers from the drive and everything else take turns, so neither keeps the other waiting.
- **What is scanned** (M4, 2026-12-29). A cycle looks only at the places the watcher reported, on top of what
  the last one found, when that is certain to be enough: every folder is watched, the last cycle found
  everything the base has and changed nothing here, and each place is a file changed in its place or something
  new. Everything else gets a scan of the whole folder: something gone, moved or saved by renaming, an
  overflow, a watcher that ended or cannot watch, a cycle that failed, a request, the hour. Only a whole scan
  proves that something is gone (`SyncRoot::absent`), so nothing is ever deleted on the drive without one.
- **The drive is behind a trait** (`Drive`, `drive.rs`), in no provider's words (2026-12-29): hashes and tags are texts
  that are only stored and compared. Its own matter is how content is hashed (`Drive::Hash`), what a download under
  way remembers (`Drive::Partial`), which names it takes and which it takes for one, whether it is told the id of
  something new (`new_id`), and how a folder goes without taking along what nobody saw (`recycle`). `one_drive.rs` is
  OneDrive's side, `google_drive.rs` Google Drive's; `crates/onedrive` and `crates/gdrive` know nothing of the engine.
  Texts for the user name the service through `Drive::service`.
- **Conflicts** (2026-12-29, `conflicts.rs`). A conflict whose two versions are both here is a record in the
  state database (`conflict_pair`): the drive's item, its file and the copy with this computer's version, and the
  copy's own item once it is uploaded (its *twin*).
  - It is written **before** the copy gets its name: after a crash nobody could say any more that the two belong
    together. It follows both files over renames, moves, an editor that saves a new file, a restart and a rebinding,
    and ends by itself when a whole scan finds one of them gone. Two items that want one name, a page of a Google
    document, and a version that an upload to Google overtook are no pairs: there is no second version here to choose.
  - Its **generation** is a SHA-256 of what the user was shown: of both files here the identity, size and time; of
    the drive's item and of the twin the folder, name, cTag (at Google the content's revision), hash, size and time.
    Those tell every change of content or place. OneDrive's eTag and Google's `version` do not count: they also move
    with a share or a comment, and by themselves (Google counts "even those not visible to the user"), and would ask
    the user again for no reason they can see. Only a file with neither cTag nor hash has them in it. The requests
    keep their own conditions (§5). A copy without a twin
    never has the generation of one with it, so a word for an uploaded copy doesn't cover a file that is nowhere
    else. It is compared when the user asks (`keep_version`: the disk is looked at without holding the database,
    and what the database says is compared once more in the transaction that writes the word), and by the engine right before the first step; a file
    whose time says nothing of a change is hashed then too. Any difference changes nothing: both stay, with the note
    `Changed`.
  - Until a step has begun the user can choose otherwise, or keep both, also while the engine compares. Each
    thing the engine writes for an order names its version and generation, so it never touches a newer one: that
    is done instead. A pair of which a file is gone ends in the same way only with the order it was read with.
    Once a step has begun, another choice or "keep both" is answered with `UnderWay` and changes nothing:
    `Changed` would send the user looking for a change in the files that isn't there.
  - **Keeping the drive's version:** the order is recorded as begun → the copy goes to the trash → that is recorded →
    the ordinary plan recycles the twin.
  - **Keeping this computer's version:** begun → the drive's version goes to the trash here → the copy gets its place
    (`RENAME_NOREPLACE`) → that is recorded, and in the same transaction the base learns whose file it is → the
    ordinary plan uploads it as a new version of the same item, so history, links and sharing stay → only when the
    drive has it is the twin recycled.
  - So nothing goes from the drive before the step here succeeded. A trash that refuses changes nothing (`TrashRefused`).
    When something else took the place in between, the base forgets the item, and the drive's version comes again. When
    somebody changed the twin on the drive meanwhile, it comes back and both stay.
  - **An upload whose answer was lost** may have made a twin nobody here knows of, or a newer version of it. While
    there is a record of such an upload of either file, nothing is done: the drive is asked, and as the user did not
    see what it says, they are asked again. One that arrives still later cannot claim the kept file, which is the
    original's in the base by then: it comes down as a file of its own. Else the first item would count as deleted
    here, and go to the recycle bin with its history and its links.
  - When the item changes there **between the step here and the upload**, both are kept as ever, and that is a new
    conflict with a record of its own. The old twin goes once the drive has the new copy, and nobody is told that a
    version was kept.
  - What the user wants waits for the drive's newer version as long as for a missing hash, counted in the same way
    (a move here may be held up for a minute by a program, and being offline ends nothing), then it is given up with `Changed`: a
    name this computer cannot have would hold it up for ever. The same at once when the base has forgotten the twin.
    A file a program has open is waited for, and told as such (`in_use`).
  - When changes come only from the drive for a while, the twin goes once they go both ways again. When the
    folder is left out before the twin is gone, the twin stays on the drive, like all that is in such a folder, and
    comes again when the folder is chosen again. Chosen again before the engine saw it leave, nothing has changed,
    and the twin is recycled as ever.
  - The twin is deleted as something the user named (`Decision`), so it raises no safety stop; every other deletion
    counts as always. In download-only only a copy that was never uploaded can be let go.
- **The change feed stays the core's.** Both use the one `Store`; the feed waits while the engine asks
  the drive about items (`Database::feed_turn`), or its answers would be out of date.

**The order of writes.** Each line is on the disk before the next begins. A crash after any of them
leaves the old or the new state. The journal is a small SQLite file of the engine's own, one for each
root, beside the account's database; one that cannot be read is set aside (the last one is kept), a line
that cannot be read goes alone, and either costs a download:

| # | Written | A crash after it |
| --- | --- | --- |
| 1 | the marker's round, then the database's (once, before a cycle's first change) | the root is unfinished: what the next whole scan does not find is forgotten by the base, so it comes again and is not taken for deleted; then the round ends |
| 2 | journal: a temporary name, its folder, what it is for | nothing there, or an empty file, which is removed |
| 3 | the empty file, then its identity in the journal | the download goes on from what is there |
| 4 | the content, read back and compared; journal: size, time, hash and the base item to come | the finished file is checked again and used, not fetched again |
| 5 | the base forgets the item, or gets which file it is now (`Adopt`), where the plan says so | both versions count as new, or the file at the place is the item: nothing is taken for an older version of the other |
| 6 | the rename, or the exchange | `SyncRoot::recover` says which; the base item of 4 is recorded |
| 7 | the replaced file to the trash, or beside the new one | as after 6, or done |
| 8 | the base item | the journal's line is only closed |
| 9 | the journal's line goes | done |
| 10 | the marker's round, then the database's | as 1 |

A folder is made and then recorded, a move is done and then recorded, and a removal is marked, done and
recorded; cut short in between, the next plan finds both sides agreeing (or the mark) and records it.
A removal is counted in the transaction that records it (`Store::recent_deletions`) when the plan says
so, also when a crash came in between; every answer to a stop begins the count anew. A place that would
make the base's folders a loop is not recorded, and the item is forgotten: the next plan finds it again.
An interim name and its mark are in the base before the move. The mark of a removal is taken back only when
it is certain that nothing was moved: after an error with something else at the path, or when nobody can look,
it stays. When the database or the journal cannot be written the cycle ends at once, whatever else ends it too.

**A change of the drive** (M4, 2026-12-29; `send.rs`) has its own order. Its records are in the state database,
not in the journal: what was changed goes into the drive's tree and into the base in one transaction
(`Store::record_own_step`), so no crash leaves the one without the other, and the address of an upload is a
secret that no other file holds.

| # | Written | A crash after it |
| --- | --- | --- |
| 1 | the marker's round, then the database's | as above; what was deleted here and not yet there comes again |
| 2 | what the plan says comes before: the item forgotten or adopted, a name for a moment, the mark of a removal | the next plan has the same step |
| 3 | for whatever makes something new, a folder or a file's content: a record of what is asked for and which file or folder here it is (`under_way.rs`, `Store::keep_upload`); for an upload its session too, before any content is sent and after each part | the drive is asked what became of it; an upload goes on in its session |
| 4 | – the request – | done or not; see below |
| 5 | the drive's tree, the base and the end of the record, together | done |

- **A lost answer is looked up, not repeated blindly.** Whether the program ended or the connection did, the
  change was made or not. For whatever makes something new there is a record, also for a small file that needs
  no session and for a folder, and before the next plan its fate is found out: the feed has told, or the drive is
  asked. What was made goes into the base as it was sent, so a rename, an edit or a deletion made meanwhile
  is that, and no second item comes down. A file deleted here after its answer was lost therefore goes to the recycle
  bin; only when the program was killed in between, and nothing that is missing counts as deleted, does it come back
  once. When the drive cannot say, or its feed kept moving while it was asked, nothing of that file or folder is made
  under another name until it can (`Worker::may_be_there`). A drive that takes ids for new items (Google) gets one
  that is in the record before the request: then the item is asked for by its id, wherever it is by now, and a
  request for the same place uses the same id, so one that arrives late cannot make a second. What was not made may
  still be on its way: the record stays for an hour, or while a plan wants the same. A session nobody wants any more goes at once. When a plan has the step
  again, `crates/onedrive` looks whether the drive has the result already before it makes anything ("Writing to
  the drive"). So there is one item, never two. Three cases are left, and none loses anything: a file that
  SharePoint altered while its answer was lost becomes a conflict copy, and so may one that the drive finishes
  more than an hour later. And on a drive that chooses the ids itself, a file with the same name, size and hash that
  somebody else put in the same place in that moment, or an empty folder of the same name, is taken for ours
  (accepted, 2026-12-29): when the user had deleted theirs meanwhile, the other's goes to the recycle bin, where the
  same content can be restored.
- **Only what the plan saw is changed.** Each request carries the version the plan was made with. A folder's
  version does not say that somebody put something into it a moment ago, so it is listed, with every folder in it,
  before anything is written down, and again by the drive's own side directly before the request
  (`look_and_recycle` for OneDrive). **What is left** is the time between that answer and the request's arrival. It is
  short as a rule and **30 seconds at most** (`LOOK_COUNTS`): the provider crate may wait or try again within a request,
  and one that takes longer is given up for another look, three times. Graph has no request that would close the gap;
  what comes into the folder in it is in the recycle bin with it. And each item that must be gone here is looked for
  once more.
  A deletion marks its items before, and the mark goes only when it is certain that nothing was deleted.
- **A file is hashed before it is sent,** and the provider crate checks what it reads. A file that changed is
  not recorded as synced; one that changed after it was sent has the state it was sent in in the base, so the
  next plan sees the edit.
- **Our own changes are in the tree at once,** unless a page of the feed has a newer version of the item.
  The feed is held up while one is recorded, for 10 seconds at most.
- **"Up to date" is only said when it is true.** While a change waits for the feed, because the drive has another
  version than the feed told, a name is taken or a folder to delete holds something unknown, and while a program
  still writes to a changed file, the state stays `Syncing`. After 5 minutes in vain (`TOLD_WITHIN`,
  `WRITTEN`) it is an issue; so is a change that cannot be made before another one that waits. Whatever the feed
  tells meanwhile lets the change be tried again, and does not shorten that time: news of other files say nothing of
  this one.
- **What waits for a name is told, also beside steps that never end** (2026-12-31). While a plan has steps, one of them may clear the way,
  so the planner gives what waits apart from its reports (`Plan::waiting`). The engine tells it once a cycle has done nothing and
  the steps left only wait, as for a file the drive refuses.
- **An edit does not wait for a name.** The new content of a file goes to its item, which is known by its id, also
  when its rename, its move or the new folder it is in was refused, and while the feed has to tell who has the new
  name; the base keeps the old place, so the next plan has the move again. Every other step needs the ones before it.
- **A full disk here** ends only what needs space: no further download is begun, uploads, moves and deletions go
  on, and then the cycle waits for space.
- **Large files wait on a metered network** (`Settings::large_files_wait`, a size in bytes, for M6): transfers of that
  size or more are not begun, in either direction, and one under way stops at once, a download with its part and an
  upload with its session. What needs such a file first waits with it; everything else goes on. It can change at any
  time (`Engine::large_files_wait`). `View::large_files` and `large_bytes` say what waits; it is no issue, and the
  state is not `UpToDate` meanwhile. They are zero while the engine cannot go on for another reason.
- **What the drive refuses** waits as an issue of that file. A version it no longer has, or a name somebody took,
  waits for the feed. When it is full, files at least as large as the one refused are not tried in that plan.
  Files that need the SharePoint permission are tried once an hour; everything else is uploaded.

**What goes to the trash is written down first** (2026-12-29), in the journal, as a notice that nobody has seen
it there; the notice goes once it was seen there as expected, or certainly never went. So the user is told when
a change made at the last moment ended in the trash and its name was taken before it could be put back, with its
name there, and also when a fault or a crash kept Asya Drive from looking. Such an issue (`Group::ChangedInTrash`)
outlives cycles and restarts. It ends when the file has left the trash or is back, or when the user has read it
(`Engine::dismiss`, by time: each notice has a later second than all before it, so none is dismissed
unread). When the user takes another folder, `carry_over` takes the notices into the next journal before the
old one is deleted. The journal also has how much each thing in the trash holds, for the window.

**Google's own rules** (2026-12-29, written, not built yet). Where a rule was open, the one that is safest for the
user's files was taken.

- **A document is a page here.** Google's documents have no content to download. Each is a small HTML file that
  opens it, and the planner sees a file whose name, size and hash are the page's. A page is known by what is in it
  (`Drive::page_in`), not by its name: small files are read for it once, and a file the base knows is not read again.
  A page is never uploaded. Renaming or moving it renames or moves the document; without its suffix it
  gets its name back, since no browser would open it. An edited page goes on as an ordinary file beside a new page. A copy
  stays where it is and is reported (`Reason::LinkCopy`).
- **A deleted page does not delete its document.** The user is asked (`Group::LinkDeleted`), because the page
  looks like a mere shortcut and is the only thing here that stands for the document. Until there is an answer the
  document stays on the drive, the page is not made again, and only what would trash the document waits: its own
  deletion and that of the folders it is in. `Engine::answer_links` takes an answer for one, some or all, and only for those that
  are shown at that moment. The question outlives a restart. The answer does not: what was not carried out is asked again,
  and so is a deletion the drive refused. "Move to trash" is about the document as it was when the user was asked: one
  that somebody edited since is asked about once more (`Worker::only_as_asked`). What it was then is in the journal (`asked_link`), so
  that this holds for an answer right after a start too; without it the question comes once more. An answer given while a cycle runs counts for the next one
  (`Desk::unplanned`). A scan that was not whole neither asks nor withdraws a question.
- **A page here has its document on the drive, or the user is told why not.** That holds whenever the engine
  rests, and the random courses check it. A page that comes back from the desktop's trash brings its document back
  when it was Asya Drive that put the document into the drive's trash, and before it the folders above it that Asya
  Drive trashed. Google does not say what becomes of an item that is taken out while its folder stays in the trash;
  the tests try both, that it stays gone and that it moves to the top. In every other case the page is
  reported (`Group::LinkInTrash`): a copy of the page, a document or folder that somebody else trashed, a drive that
  refuses, a root that only downloads. There the user decides (`Engine::restore_documents`), and that
  takes other people's folders out too, with everything Google trashed along with them. That word holds while a page
  of the document is here, and only where the drive may be changed. A copy whose document is gone for good says so
  (`Group::LinkCopy`); a root that only downloads is the one exception, and says nothing of such a copy. While the
  drive gives no answer about a page that came back there is no plan: a plan would make a second folder there. It is
  asked again after one, two and four minutes, and not in between; then the rest goes on without it. A page whose folder
  stays in the trash is not asked for at all: Google would put the document somewhere else. What Google proves to be gone
  for good when it is asked for it (`Restored::Gone`) is recorded at that moment (2026-12-31), of a document, a file and a
  folder alike: the change feed may tell it later or, after a full listing, never, and until then it would be told as in
  the trash. A refusal without that proof stays "in the trash".
- **Deleting goes item by item, the deepest first** (`trash.rs`). Google trashes a folder with all that is in it and does
  not say what that was. So each item goes alone and its answer is recorded at once; a folder is empty when its turn
  comes. A long deletion goes in groups of 8 (`send.rs`), and before each one the engine looks whether the items are still
  gone here, so a folder that is put back keeps what had not gone yet. OneDrive needs none of this: there a deletion is
  one request. If something new went along all the same, the folder is taken out of the trash again, the drive is listed in full,
  and the activity says what was put back with it (`Done::Kept`). If it cannot be taken out, the user is told
  what went along (`Group::TookAlong`) before the engine accepts it.
- **What was asked of the trash is written down first, and afterwards only looked at.** `begin_trash` records every
  item before its request (`own_trash`, `'asked'`). When no answer was heard, the next cycle asks what became of the item
  (`Drive::look_in_trash`) and never repeats the request: an item that is still there goes only when a new
  plan says so. Something changed in the last moment is taken out again, however late that is seen.
- **An upload can overtake somebody's.** Google has no request that says "only if nobody changed it". The file is looked at
  directly before the upload ends, and afterwards its history is asked whether a version came in between
  (`overtaken.rs`). What has to be asked is written down before the base learns of the upload, so a crash does not lose the
  question. A version found is reported (`Group::Overtaken`); it is in the file's history on the drive. When the history
  still lacks our version after 5 minutes, or cannot be read for 24 hours, the user is told that it may have
  happened (`Group::MaybeOvertaken`), and also when the question was lost. At most 30 versions of one file are asked about. These notices stay until they are read
  (`Engine::dismiss_group`), and reading them covers no notice that comes later, whatever number the caller gives.
- **Several files of one name** (2026-12-31; until then none came and all were reported). All come: one under its own name,
  the others as `name (2).txt`, `name (3).txt`. Their names on the drive stay as they are, and a number is never sent there.
  The planner knows nothing of it: it is shown the drive as if each file had its name here there too (`given.rs`), and
  what goes to the drive has the drive's name again (`Given::name_there`). Which name a file has is in the state database
  (`given_name`, schema 4), written before the first step that uses it, together with the drive's name it was made from.
  - **Who has which name.** Folders keep theirs. Then come files synced here under their own name, then those with a number
    already, then the others in the order of their ids: the lowest has the plain name, the rest the first number that nobody
    has. An id never changes, so a second computer or a new database that begins with the same files gives the same names.
    One that saw them come one after the other may have them otherwise.
  - **Nobody's file is renamed because another came or went.** When the plain one is deleted, moved or renamed there, the
    numbered one stays numbered. A file really called `name (2).txt` that comes later gets a number itself. The one exception
    is a folder that comes with a file's name: the file gives way, as folders are not numbered.
  - **Here:** editing, moving and deleting a numbered file does that to its own item. Moved to another folder it keeps its
    number here. Renamed, the drive gets the new name; renamed to the name it has there anyway, nothing is sent and the number
    is gone. A copy of it is a new file with the name it has here, and so is one that is uploaded anew because its item was
    deleted there while it was edited here.
  - **There:** a new name on the drive is its name here. From our own trash it comes back under its number.
  - Names are compared as the disk and the drive do (`clash_key`), so on a disk that takes `a` and `A` for one name those are
    two files of one name too (§8, "Windows and macOS", Names). Documents count with the name of their link.
  - **Update from 1.0.0:** what was synced keeps its name, and the reported ones come. When the user has a file `name (2).txt`
    of their own that was not synced yet, the two are one if they are equal, and else both are kept, as for any file.
  - **A crash** before the names are written gives the same names again; after it they are known.
  - **A name stays reserved** while its file is in our own trash, or waits to be deleted here: a new file of that name gets
    the next number, and nobody is renamed when the first is back. The same while the drive leaves a file out of its list. A
    folder that is not synced takes no synced file's name; new files leave it free.
  - **Conflict names.** When a numbered file gets one (`a (2) (conflict, …).txt` here), the drive gets it made from its own
    name (`a (conflict, …).txt`). That is written down after the drive has answered and before the step is in the base: when
    the program ends in between, the next plan sees a new name on the drive and gives it to the file here. **Two
    exceptions**, in which the drive gets the number too: when another item of that folder has the other name already, and
    for a conflict copy that is uploaded as a new file, since a new file has no other name.
  - **What the user is told** names a file as it is called here. Only where the drive has to be searched it is the drive's
    path, with the name here beside it.
  - **Still reported** (`NameReason`, same name): folders of one name, since everything in them would have another path on
    each computer. And a file that is moved, or made, here where the drive has another one of that name already, although
    that is called otherwise here: `crates/gdrive` makes no second item of a name. It stays here, and another name
    helps. The message names the numbered file that has the name there, as nothing here is called so.
  - An item that is missing here is never taken to be another one of the same name.
- **An item in several folders** is shown in one of them, the one it was in before if it still is there; that is a remark
  (`Group::SeveralFolders`), as are documents and encrypted files (`Group::is_synced`), and no problem.
- **What was synced and is no longer in the user's drive** is reported (`Group::LeftDrive`), only when there was something of
  it here, and until it is read. Google reports an item that was deleted for good and one this account may no longer
  see in the same words (`removed`). So neither counts as a deletion: the copy here stays, is not uploaded again, and is
  reported the same way (`Existence::Lost`). It ends when the user deletes the copy. The price is a copy that stays
  after a real deletion for good; the other way round a file could be lost whose owner only ended the sharing. What was
  in the drive's trash before counts as deleted, also when the trash is emptied later (`Tree::was_in_trash`), and so
  does a document, whose page holds nothing. Only when it is trashed and gone for good between two looks at the change
  feed is that not known, and the copy stays. After a sign-out nothing is known of a lost file: when the same folder is
  chosen again, the copy is a file as any other that only this computer has, and is uploaded. Shortcuts, files the owner does not offer for download, and folders whose content
  is hidden are not synced and say why.
- **An upload that Google ends again and again** is begun anew at most `MAX_RESTARTS` times in a row. The count is kept
  with its session, over restarts of the program; after that it waits an hour and longer before it is tried again.
- **The `Drive` trait has no default answers.** Every provider and every fake writes each of them, so that a rule like
  these cannot be missing without anybody noticing.

**The journal stays a file of its own** (decided 2026-12-29), and no table of the state database. The two
protect each other: when the state database is lost and made anew, the journal, which goes by the number in the
root's marker, still knows of a file of the user's that an exchange left under a temporary name; when the journal
is lost, what line 5 wrote keeps that file from being taken for an older version. A common transaction would bring
nothing, since every act that is repeated after a crash ends the same. It is deleted with its root
(`remove_journal`).

**A temporary file is never the end of a user's file.** One that could get neither into the trash nor a name of
its own stays, is tried again with every cycle, and is reported with where it is. So is one that no line of the
journal knows, as after the journal was lost; it is not removed, for it can hold the user's version.

**After a cycle that did not finish** nothing missing here counts as deleted
(`Scan::prove_nothing`), nor when the scan was not whole; the cycle that looked at everything ends that, and
another follows at once. An item that is in the base, exists on the drive and was never listed has the drive
listed in full (`Store::list_in_full`), once in a run of the engine. If the list leaves it out again, it stays as
it is and is reported.

**One file does not hold up the rest** (2026-12-29). A plan is through when nothing is asked, nothing is stopped,
and every step left only waits for its time (a file refused or in use, no usable trash) or for such a step. Then a
resync is over, though that file may never come. A file of which both versions were to be kept is forgotten by
the base first, so that both are kept whenever it does come. After a resync in which the drive may be behind, an
item it was asked for by its id and does not have is forgotten too: it is a new file here, not one to delete.

**Part of a download keeps no folder.** The planner is not told of the temporary files the journal has, and
they are removed before the folder they are in goes to the trash.

**While an account only downloads** (its user has not agreed to more, §4) nothing on the drive is ever changed, and what was done here
stays:

| Here | On the drive | What happens |
| --- | --- | --- |
| new | – | stays, not uploaded |
| edited | as synced | stays as it is |
| edited | edited | both kept: the drive's version gets the name, yours the conflict name |
| edited | deleted | stays, no longer synced |
| as synced | edited | replaced; the old version is in the trash |
| as synced | deleted | to the trash, within the safety limits |
| deleted | as synced | stays deleted here |
| deleted | edited | comes back: the change is newer than what was deleted |
| renamed or moved | edited | the new content comes to where the file is now |
| renamed or moved | renamed or moved | follows the drive |
| renamed or moved | deleted | stays, no longer synced |

Deletions made here meanwhile are in the base as such. **When changes begin to go both ways**
(`Settings::two_way`, `sync_root.two_way`) they are not taken for deletions: with a whole scan, the base forgets
what is not here, and what has another synced file in its place. So it comes again, what was edited or made here
is uploaded, and nothing is deleted on either side. The same happens when it is turned off and on again.

**Checks.** `LocalAsScanned`, `LocalFree` and `LocalHoldsOnly` are made by the calls of `crates/local`,
with the state the scan saw or an earlier step left. A change of the drive is made only from the version the
plan saw, by the drive itself. For what changes this computer, `RemoteAsSeen` for a file's content is the
download's own proof; for names and folders it is what the feed last told, read right before: these steps
change only this computer, so a newer name costs one more move and never a file. `RemoteGone` is a
request to the drive, right before the trash. A step whose kind of check the engine does not know is not
done.

**What waits and what fails.** Offline, throttled and Microsoft's errors end the cycle, keep what was
downloaded, and wait: the time asked for, else 5 s doubling to 5 minutes. A full disk ends it, once
everything that needs no space here is done, and is looked at again each minute. A file in use, or one that OneDrive is not ready to give (`try_later`: an hour,
doubling to a day), waits alone; a time further off than a day was written while the clock was ahead, and has come. When the drive no longer has a version its feed listed, the feed is asked
for and has 5 minutes to tell; asked for in vain again, the file is reported and waits like one that failed.
The drive is then listed in full too, once for each such version (2026-12-29, found by a random course): a
personal drive tells of a deleted folder and not of what was in it, so of a file that was moved into the
folder just before nothing else ever says that it is gone, and an edit of it here would wait for good. What
the listing leaves out is asked for by its id, as always. The listings count as the feed's failures do, so
a drive that never tells is not listed without end. Of such a file that nobody touches here nothing would
ever ask, and it would stay on this computer for good: so the drive is listed in full **once a week**
(`LISTED_EVERY`), when nothing else is left to do. The time of the last one is in the journal. Not more often,
as it takes hundreds of requests on a large drive, and nothing is lost meanwhile: what stays too long is a
copy of a file that was deleted.
A file refused, or started again `MAX_RESTARTS` times, is reported and not asked for again before it changes
there. The count is in the journal with what was fetched, so a restart of the program does not begin it anew.
A file served otherwise than described is kept, and reported as long as it is so. Without a usable trash the steps that need one wait, and the others go on.

**A stop keeps its number** while everything it shows would still be deleted; what comes later is
not in it. An answer names that number and holds for the files it shows, each until it is gone from the plan or
the base. It is not stored: after a restart the user is asked again about what is left, and nothing of it is
deleted before. After a crash in the middle of deleting on the drive nobody is asked: the cycle was not finished, so
what is missing here counts as not deleted (`forget_missing`), and what was not deleted there yet comes back here.
The user deletes it again if they still want that.

**An answered stop stays in the view** until it was carried out, with `Stop::answered`, for that can take as long as
the drive cannot be reached. The state is then what the engine does or waits for, never `SafetyStop`. The first
answer holds and a second one is refused (`Answered::Changed`): a late click must not delete what the user
wanted to keep, and of what is being deleted some may be in the trash already, where it can be taken out. What comes
back as a question, after a restart or for other files, is not answered. Once no step of a plan is about any of its files
any more, though one of them can't be judged, as in a folder that can't be read, it is not shown (2026-12-31): nothing is
under way, maybe for good. The question itself goes on, and so does the answer, for when that file can be judged.

**Kept over restarts,** beside the database: the journal of temporary files, the issues with the
time each began and is tried again, the safety stop that is shown, with its number and its files, and everything the
user was asked about that is still open.

**The first view has them** (2026-12-29). The first cycle can take minutes, and does not end before the drive can
be reached; without them the user would read that every file syncs and nobody asks them anything. So they are
read before an engine shows its first view. `View::issues_known` says whether that worked: an empty list means
"none" only then. They may be out of date, as when a file was mended while Asya Drive was off, and stay until a
cycle has looked again. The stop is without the files the base no longer has, and can be answered at once; the
answer holds for its files alone, as always, and the next plan does only what is still to be done of it. One about deletions on the drive is not shown when changes no
longer go there. What waits to be fetched or sent is not known before both sides were compared: until then the
state says that, and never "Up to date".

### Where a sync root may be

A sync root is refused when it is `$HOME` itself or one of its parents; when it contains or lies
inside `$XDG_CONFIG_HOME`, `$XDG_DATA_HOME`, `$XDG_STATE_HOME`, `$XDG_CACHE_HOME` (font, shader
and program caches are read back and handed to libraries and drivers), `~/.local/bin`, `~/.ssh`,
`~/.gnupg`, `~/.var`, a trash directory or the app's own data; and when it overlaps another root,
or on Windows a folder that another program keeps in sync: OneDrive has the libraries it syncs in `{organisation}\{site} - {library}` too, and two programs in one folder undo
each other's work. They are read from Windows' list (`SyncRootManager`) at each check.
Otherwise a shared folder could deliver an autostart entry, a systemd unit or a shell start-up file,
which runs at the next login. For the same reason a root may not be, or lie inside, any hidden
folder of `$HOME` (`~/.bashrc.d`, editor plug-in and browser profile folders run code without an
exec bit), `~/bin` or a folder on the user's login `$PATH` (from systemd's user environment, not the
sandbox's; empty, relative, `/` and `$HOME` entries ignored), nor contain one. Outside home a root
is refused under `/tmp`, `/var/tmp` and `/dev/shm`, when the user does not own it, and when any
parent is writable by another user (a root-owned sticky folder excepted). The app's own files never
live inside a root. A folder is checked when chosen, and the check returns a token bound to its
identity; adding, moving or rebinding a root takes that token, checks everything again, and opens
the folder with `O_DIRECTORY | O_NOFOLLOW` before comparing its identity.

### The user's files

`crates/local` (`asya-drive-local`, built with M3, decided 2026-12-22) is the only code that touches
them. Every operation is told what it expects, does nothing when the disk shows something else
(`Changed`: look and plan again), and only ever deletes our own temporary files and trash records.

- **The root is known by its identity, its disk and a marker.** Binding a folder writes
  `.asya-drive-root` in it, a small text file with a random 128-bit number and a round, which the
  state database keeps too. Without it a folder that was emptied looks like one whose files were all
  deleted. `SyncRoot::open` tells `Missing`, `Replaced` (the empty folder a disk is mounted on, a
  restored copy, another disk's UUID), `Unmarked` (emptied), `OtherMarker`, `Older`, `Newer` and
  `OthersWrite` apart, and in none of them is anything deleted. The marker is written whole under
  another name and renamed, so it is never half there and never overwrites a file, not even one of
  the user's hard-linked to its name; one that is not ours stays. Binding also tries
  `RENAME_NOREPLACE` and `RENAME_EXCHANGE` on two empty files of ours. An open root keeps its disk
  from being unmounted, so the engine opens it for a cycle and closes it after.
- **A copy of the disk is not the root.** On XFS and F2FS nothing in `f_fsid` tells a copy from the
  original, and its inodes and birth times are equal. So the record holds the file system's UUID
  (`FS_IOC_GETFSUUID`, Linux 6.9; `XFS_IOC_FSGEOMETRY` on XFS before), and a clone, which has the
  same UUID, is told by the round: `begin_cycle` raises it in the marker, then the database stores
  it, before the first change of each cycle, and `end_cycle` again after the base's last one. A
  folder that is behind the database is an older copy, one more than a round ahead means the
  database is one; both need a fresh base. One round ahead is a crash between the two writes. A
  round is odd while a cycle is under way. A root found so (`is_unfinished`) may be a clone made in
  the middle of the cycle that crashed, with the same round and without what was synced after it: in
  its whole next cycle nothing counts as absent, and what is missing is brought back. The price is
  that a file the user deleted between the crash and that cycle comes back once. A copied folder
  has the original's marker, which the database refuses; when the user wants it all the same,
  `bind_copy` gives it a marker of its own, unless it is the original itself. A Btrfs snapshot is a
  copy too: its file system id is another. A marker whose round Asya Drive cannot have reached (2^48)
  is replaced when the folder is bound.
- **Which file systems:** ext2 to ext4, Btrfs, XFS, F2FS, bcachefs and ZFS. Any other is refused, an
  unknown one too: network, FUSE and system ones as "network or virtual", tmpfs as a temporary
  folder, FAT, exFAT, NTFS, OverlayFS and eCryptfs as unsuitable. So is a folder that was made to take upper and
  lower case for one (`chattr +F`, 2026-12-30): Linux cannot change only the spelling of a name there in one step,
  which the other side may ask for. The tests of `crates/local` and the engine use such a folder all the same, for
  what a Mac's disk does; the stand-in for that step is behind the feature `testing`, which no program of ours has on.
- **Checking a folder** compares places by device and inode as well as by path, so a link or a bind
  mount to `~/.config` is `~/.config`. The default XDG folders count beside those the environment
  names. What a hidden name in home, or any name in a folder of settings, leads to is refused like
  the name itself, with all above and below it: `~/.mozilla` may be a link to another disk,
  `~/.bashrc` one into a folder of dotfiles (a link to home or above it says nothing and is passed
  over). The root itself may not be writable for others, checked again each time it is opened, since
  what they put there would go into the account; a folder above it neither. A group's permission is
  accepted only when nobody else is in that group (most distributions give each user a group of
  their own; `root`'s counts as private while only system accounts are in it); access lists are
  read. Where the lists of users cannot be read no group counts as private, and in a Flatpak, whose
  lists are its own, only one with the user's number. In a sandbox that maps only the user, `root`
  and other users look the same, so a folder above the root that belongs to either is taken for
  `root`'s there; its permissions still count. The check token holds the names still to be created,
  all of them made 0700.
- **Never outside:** `openat2` with `RESOLVE_BENEATH`, `NO_SYMLINKS`, `NO_MAGICLINKS` and `NO_XDEV`;
  otherwise the path is walked name by name with `O_NOFOLLOW`, which gives the same guarantee. The
  second way is not only for old kernels: systemd's `RestrictSUIDSGID=`, which our unit sets, blocks
  `openat2`, because a filter cannot read its arguments. The tests run both.
- **Another file system or Btrfs subvolume below the root** is reported and not entered: a snapshot
  folder must not be uploaded, and nothing can be renamed across.
- **A scan never says "absent".** It tells what is there and how well each folder was read:
  `Complete`, `Changed` (its times moved while it was read, so names may be missing) or
  `Unreadable`. Even when all are complete, an item moved from a folder not read yet into one read
  already was told nowhere. So every folder is looked at once more after the last was read: when
  none changed, there was a moment at which the disk was as it was told. In a tree somebody works in
  that would hardly ever be so; `scan_again` reads only the folders that changed once more, up to
  ten times, looks at those first afterwards, and tells what replaces what was told. Memory is
  bounded but for a small record for each folder and 8 bytes for each item: one buffer, one open
  folder, and about 8,192 names of subfolders in all; a folder with more is read again for the rest.
  File times can be equal for two changes within one tick of the kernel's clock (10 ms), so a folder
  or file changed less than 20 ms ago is read after that time has passed.
- **Only `SyncRoot::absent` concludes that something is gone**, and a deletion at the provider
  requires the `Absent` it gives. It takes what the base has and a scan did not tell at its path,
  each with path and identity, and wants: a scan of the whole root, in which nothing changed
  meanwhile and everything was read; the root there before and after, and its last cycle finished;
  the same item told nowhere else, or it was moved (other hard links that are still in their places
  are counted by the caller); and the system's own answer at the path, which also covers a damaged
  ext4 folder whose names are left out without an error. Nothing may be there, or certainly another
  file or folder, which `Absent::instead` tells. That is not always a deletion: a file in a file's
  place is how most editors save, and only the plan says what it means. An identity that is not
  clear, a link or a special file proves nothing. `still_absent` asks once more right before the
  deletion, and says no when something else is there than before.
- **Only what Asya Drive read or wrote goes into the base.** A state a scan gave may hold an edit
  nobody has read; stored as synced, it would never be uploaded. So the base takes a `Synced`, which
  only `crates/local` makes: from a file read from beginning to end while it stayed the same (for a
  file edited here it is stored only after the provider has confirmed the upload), or
  from a download as it was sealed (its size and time after its content was checked), never as it is
  found after it got its name. A file edited in between is then different from its base, and the
  next scan finds the edit. `accept` in `trash_folder` runs twice over everything.
- **A download** is written as `.asya-drive-tmp-<32 hex digits>` beside its file, 0600 until it is
  placed, so a private file's new content is never open to others. It is read back and compared with
  the announced hash, gets its time, is synced and sealed; the sealed record goes into the database,
  then it is renamed and its folder synced. A new file gets the permissions a nameless file
  (`O_TMPFILE`) gets in that folder, which includes the umask and default access lists. A
  replacement keeps the old file's permissions, group, access list and `user.` attributes (tags);
  when the group or list cannot be kept, only the user keeps permissions, since whom the group kept
  out would count as others. A download leaves a hundredth of the disk free, at most 1 GiB; when it
  cannot (`NoSpace`), syncing pauses and says so.
- **The replaced file goes to the trash.** After the exchange it is under the temporary name, and it
  is the user's, not ours: unchanged, it goes to the trash as an item deleted from its old path;
  changed in the last moment, open in a program, or when the trash does not take it, it becomes a
  copy beside the new file; `trash_displaced` refuses what is not certainly as expected. It is not
  simply deleted, because a program may still write to it, and that must land somewhere. The cost is
  a trash that grows with each change made elsewhere; `Trashed::bytes` lets the window show how much
  Asya Drive put there. The exchange is never undone (it was at first: undone, then a crash, then the
  clean-up of temporary files deleted an edit): a file that was ever under a user's name is never
  unlinked, and a sealed temporary file only while its size and time are the sealed ones.
- **A file a program has open for writing is left for the next cycle** (`InUse`), or what the
  program saves next would land in the trash unnoticed. A read lease (`F_SETLEASE`) tells, and keeps
  new writers waiting during the exchange or the move; one that waited has the old file, which then
  becomes the conflict copy. The lease's signal is set to `SIGURG`, which is ignored; the usual
  `SIGIO` would end the daemon. Where no lease can be had (a file of another user, one that cannot
  be read) a program that has the file open is not noticed, and what it saves late is in the trash.
  Leases and UUIDs have no safe interface in any crate: `src/linux/lease.rs` is the only unsafe code
  on Linux, and the crate denies it elsewhere.
- **After a crash,** the recorded name, identity and seal of the temporary file say which state it
  is in (`SyncRoot::recover`): not placed, exchanged, placed, or placed and then edited. `NotFound`
  proves nothing: the user may have renamed the folder, with the old file in it under the temporary
  name. The record stays open; when a scan meets the name anywhere, `found_temp` continues from
  there, and only a scan of the whole root that does not meet it closes the record
  (`Scanned::closes`). A temporary file whose identity was not recorded yet is still empty, and only
  an empty one is removed. One that holds something and has no record may be a user's file: it is
  reported.
- **Trash:** the item's record is written and synced first, then one rename that replaces nothing.
  Afterwards the item is compared again, and put back when it was changed in between. A folder goes
  as one item, after everything in it was accepted, and is read once more in the trash. Nothing is
  copied to another disk's trash, since that would mean deleting the original. A shared `.Trash` is
  used only when it is `root`'s or the user's; in a sandbox, where `root` shows as nobody, only the
  user's, and otherwise `.Trash-<uid>`. A Btrfs subvolume that
  is not mounted by itself has no trash it can use, so nothing in a root there can be removed.
- **Names:** Linux keeps names apart that a provider may take for one (upper and lower case, composed
  and decomposed letters); `Name::clash_key` finds them and the engine reports them, neither is
  renamed. Names are never normalised, with one exception (2026-12-31): the File Provider of macOS takes the letters of
  a name apart before it hands it over, also when the user typed them whole. A new name from there is put together
  again (`Name::composed`), else nobody on Linux or Windows finds the file by typing its name; one the drive has that
  way stays. At the top of a root `.Trash`, `.Trash-<number>` and
  `lost+found` belong to the system. A path with its root is at most 4,095 bytes. A name may hold
  characters that turn the direction of the text; it is kept, and making them visible is the job of
  the window and the CLI.
- **Hard links:** each name is its own file. Replacing one leaves the others with the old content.
  **Sparse files** are read as the zeros they show and come back without holes. **Links, sockets,
  FIFOs and devices** are reported, never opened.
- **F2FS gives birth times only when it was made with `inode_crtime`** (seen without on 2026-12-22):
  there the rule for file systems without them holds (above, "Identity").
- **Memory maps:** the first write to a page through a map moves the file's time, every later one
  nothing at all until the page was written to the disk, and writing it back moves nothing either. A
  later scan therefore would not see such an edit. So a file is written to the disk (`fsync`) before
  its state is taken and its content read: from then on the next write to any page shows. It cannot
  work on tmpfs, where no root is.
- **Tests:** another program's edit, a crash and a failure at every single step of replacing,
  placing, renaming and trashing, an edit between a crash and the next start, and a change at every
  step of a scan, judged over all folders; a writer killed at random moments; memory maps; a scan
  against a plain walk (property test). The same tests run on ext4, XFS, Btrfs, F2FS and tmpfs in
  `tools/local-tests/run.sh`, a virtual machine that needs no root and adds a full disk, disks
  mounted inside a root, a disk that comes back as another device or as a copy, a damaged ext4
  folder, and power cuts: the machine is killed while it writes, and after the next start the file
  is whole and no version that was there is lost.

### Watching the local side

`crates/watch` (`asya-drive-watch`, decided and built 2026-12-22) watches; it depends on no other
crate of ours. It only says **where to look again**, never what happened: a report too many costs
a look, and whatever it is not sure of becomes a wider place, up to "scan everything".

- **inotify directly, through `rustix`**, not the `notify` crate: watching through descriptors,
  recognising a moved folder by its watch, and falling back on a limit all need the watch numbers
  that `notify` hides, and it adds watches by path, following what is there. No new dependency.
- **Watch, then list, the same open folder** (through `/proc/self/fd`), so nothing created in
  between is missed. Folders are opened below the root with `openat2` (`BENEATH`, `NO_SYMLINKS`,
  `NO_XDEV`), or name by name where a filter forbids it, as our own unit's `RestrictSUIDSGID=`
  does: links, loops and other mounts are not followed; Btrfs subvolumes are. Before a
  folder's content is trusted its watch number proves that the path still leads to it.
- **The disk is asked, not the event**: a folder's event makes the watcher look at that name now. A
  moved folder keeps its watches and is reported whole at its new place; one that left the root
  loses them. Nothing is reported about a name because of its kind of event, only that it changed.
- **Mounts** inside the root give no inotify event; `/proc/self/mountinfo` is polled for them. No
  descriptor inside the root stays open between events, so its disk can be unmounted.
- **The root gone** (unmounted, deleted, moved, replaced) ends the watcher with that reason; the
  root's identity is checked before every report. It is a fault, never a deletion. Running out of
  descriptors or memory says nothing about the root: the watcher leaves the events in the queue and
  tries again a second later. A mistake inside the watcher ends it with a reason too, never silently.
- **An overflow** of the kernel's queue makes a new walk over all folders and then a full scan. The
  engine still scans every root at start and periodically: writes through a memory map, through a
  hard link outside the root or by another machine never reach inotify. Events speed sync up;
  scans make it right.
- **Hard links:** a write is told only under the name it was made through, so when a file that is, or
  was in the base, at a reported place or below it has other names (the same identity), the engine
  looks at those too, and a file named as open is open under all its names.
- **Limits.** `fs.inotify.max_user_watches` and `max_user_instances` are per user. When one is
  reached the watcher gives **all** its watches back, so editors and other programs are not left
  without, asks for a full scan every 5 minutes, and tries again when the limit was raised or after
  an hour. It reports the limit, its value, the folders of this root and a value that is enough,
  for the one sentence the user can copy.
- **Folders without permission** are named (at most 1,000) and watched once permissions change. A
  folder the disk does not list to the end is named with them and tried again every 5 minutes; what
  was found in it is watched. With more than 1,000, a change of permissions makes a new walk at most
  every 5 minutes.
- **When a report comes:** after 1 s without a change, at the latest 10 s after the first (60 s
  while folders are still being added), everything together, so both ends of a move are in one
  report. While moves never pause, a report may fall between the two halves of one; the first half
  is then left for the next report, so it does not look like a deletion.
- **Files being written:** one created or written to and not closed since is named as open in every
  report until it is closed, deleted or its folder leaves. While it is written to it must not be
  uploaded, and it is reported every 60 s; once nobody wrote to it for 10 s it is reported as
  **settled** and may be uploaded as it is, still open. So nothing is held back for ever: a program
  may keep a file open for days, and one changed with `truncate(2)` by its path is never closed at
  all. Should a program write on after such a pause, the file is uploaded again. Files opened
  before they could be seen (at start, in a new or moved-in folder, under a skipped name, after an
  overflow) cannot be known; for 10 s the reports say so (`more_open`), and the engine then treats files changed in the
  last 10 s as open and looks again itself. inotify does not say who closed a file: of two programs
  writing to one, the first to finish closes it.
- **Bounded:** memory only for folders (about 130 bytes each), at most 1,000 changed names per folder
  and 20,000 places before they become "this folder" and "everything", one undelivered report into
  which later changes are merged, no wake-up while nothing changes. Measured on Btrfs: 50,000
  folders with 450,000 files 5 MiB and 4 to 6 s until watched, 500,000 folders with as many files 65 MiB
  and 30 s (the kernel's own memory for watches comes on top, about 1 KiB each).
- **Our own writes are marked, never left out.** Before an operation the engine announces what the
  name will be: nothing, or a file's inode, birth time, size and modification time, read from the
  finished temporary file **before** the rename; when the operation fails it withdraws that. The
  next report that covers the name spends the announcement whatever it finds, and marks the name
  `own` if the disk shows exactly what was announced. Kept for longer, an announcement would speak
  for the user: a download put in the trash and taken back is the same file with the same times.
  **The engine's rule: it leaves a name alone only when the disk equals its base as it is now.** The
  mark is a reason to make that comparison cheaply, never to do without it: it does not say that
  nobody else touched the name meanwhile, and the check right before acting stays. Filtering by
  time ("ignore this path for a second") was rejected: it hides a save made in that second.
- A sync folder on a network or FUSE file system (NFS, SMB, sshfs, rclone mount) or on a removable
  disk without stable inodes (FAT, exFAT) is refused with an explanation: changes made elsewhere
  are invisible to inotify, and identity by inode does not hold.

### The state database

`crates/state` (`asya-drive-state`, built with M2, decided 2026-12-15) keeps, for each account, the
remote tree as the provider last described it (item id, parent id, name, kind, size, content
hash, `eTag`, `cTag`, modified time, and whether it exists) with the drive's delta link, the
selective-sync exclusions, the sync roots (each with its folder's identity, the number in its
marker file, the UUID of its disk and the round, which `Store::record_round` moves on by one at a
time and no other way), the base with each local file's identity, and the upload sessions
under way (`upload_session`); the temporary files are in the engine's journal ("The engine").

- **Version 1 changes in place until the first release** (decided 2026-12-22), with its pinned
  fingerprint: nobody has a database to keep, and migrations between versions that nobody ever ran
  would be code to carry for ever. From the first release on, each change is a migration. A
  database made by a build in between is deleted by hand.
- **The base keeps two descriptions of a file's content apart** (2026-12-22): size and hash as the
  provider describes them, compared with the remote file only, and size and hash of the content
  here (`local_size`, `local_hash`), compared with the local file only. They differ for a file that
  is served otherwise than described (§5), which would else look edited on every scan.
- **A step is recorded whole** (2026-12-22). `Store::update_base` takes everything a step of the plan
  changes (`BaseUpdate`: forget, another id, the place, the facts, what is gone) in one
  transaction, so a crash leaves the base before the step or after it. What a step writes down
  before it acts is a call of its own: `forget` alone, `mark_interim` for a name given for a moment,
  with who was given it here, and `mark_removing` for everything a deletion will take. A recorded
  place takes the first mark away, recorded facts the second; a place alone keeps `removing`, since
  forgetting it too early could delete and keeping it too long only brings a file back. An item
  the base does not have is recorded only with a place and facts: with less it stays unknown, which
  is new and never deleted. `replace_root_id` gives the binding and what is in it the drive
  folder's new id; `rebind_root` binds a root to another folder and empties its base in the same
  transaction, so the old base can never be held against the new folder. Tested against a model
  with every step stopped by a crash or a full disk, and with a writer killed in between. The
  planner's types are its own (`crates/sync`); the engine converts them.
- **Deletions add up over time** (2026-12-22, from the planner's review). A limit on one plan is
  walked around by deleting in portions, so the transaction that removes base items also counts the
  files among them, for the root, the side and the time (`recent_deletion`); the planner is given
  the sum since the start of its window (`Store::recent_deletions`). The user's answer to a stop
  begins the count anew (`clear_deletions`), and what they agreed to delete is not counted
  (`BaseUpdate::deleted` is left out). A clock that is put back leaves times in the future, which
  count as recent. A count is forgotten only when it is 30 days old *and* 1,000 later ones exist,
  so a clock that is wrong for a while loses none. **Limit:** a clock put forward looks like time
  that passed, and the window ends early; the limit on each plan holds all the same.
- **The base has no loops** (2026-12-22, from the planner's review): writing an item looks whether
  it is now in itself, however deep, in the same transaction, and refuses (`InvalidBase`). Only the
  item written can close a loop, so none is ever stored, and a walk of the base needs no bound. The
  engine that meets the refusal forgets the item, which makes it new and never deleted.
- **An upload session's address is a secret** (whoever has it can write the file) and has a table
  of its own (`upload_session`), not a column of the base. The same table has the engine's record of every
  change that makes something new, with a session or without ("The engine"): a row lives from before the
  request until it is known what became of it, and the session in it only while a plan has that upload. `secure_delete` is on,
  so the database file does not keep it; the write-ahead log does until its next checkpoint, in a
  folder only the user can read. It is redacted in every log and error, like a delta link.

- **SQLite, through `rusqlite`, with the SQLite that `libsqlite3-sys` bundles** (3.55.0 today).
  SQLite is what sync clients use for this (OneDrive's and Nextcloud's own clients, abraunegg's
  `onedrive`): transactions that survive a power cut, recursive queries for tree walks, and a
  file the user's tools can open. Bundled rather than the system's, so every distribution and the
  Flatpak run the one library, with the one set of options, that the crash and corruption tests
  ran against, and building needs no `-dev` package. Distributions whose policy forbids bundled
  copies (Fedora, Debian) build with `LIBSQLITE3_SYS_USE_PKG_CONFIG=1`, which links their own
  library instead: checked on 2026-12-15 with Fedora 45's SQLite 3.54.1, against which every test
  of the crate passes. `Store::open` refuses a library older than 3.45.3, the oldest
  `libsqlite3-sys` builds against. A key-value store (`redb`, `sled`) would need the tree walks
  written by hand; a JSON file cannot apply a page of a million-item drive atomically.
- **One file per account**, `$XDG_STATE_HOME/asya-drive/state/<account id>.sqlite3`, with SQLite's
  `-wal` and `-shm` beside it: damage, a lock or the removal of one account's database touches no
  other, and accounts never wait for each other's writes. The account list therefore stays in the
  core's `accounts.json` (§4, "The account file"); each database records the account it belongs
  to and is refused (`OtherAccount`, left as it is) when opened for another. The folder is made
  0700 and the files 0600 whatever the umask, and put back when found wider; the folder and the
  file must be the user's own and are never followed through a symbolic link (`O_NOFOLLOW`,
  `SQLITE_OPEN_NOFOLLOW`); a link, a folder, a FIFO or another user's file is refused untouched.
  The way to the folder may hold links, since `~/.local/state` moved to another disk is common
  (decided 2026-12-22): it is resolved once, the folder that holds ours must belong to the user or
  root and not be writable by everybody (unless sticky), everything after goes through the opened
  folder, and SQLite's own open, which takes a path, is checked to have led to the same file.
- **One process at a time** (decided 2026-12-22): an open database holds an exclusive `flock` on
  `<account id>.lock` until it is closed or its process ends; a second one gets `Error::InUse` and
  changes nothing. The daemon's bus name alone did not do it: two session buses of one user share
  one home folder. A folder with files on demand has a lock of its own beside it, `folder-<marker>.lock` (2026-12-30): it is shown and its
  files are moved also without the database, and after its account is gone. The daemon that shows it or moves its files holds that
  lock until it ends or the folder is an ordinary one; another one says that Asya Drive has the folder in another session, touches
  nothing, and tries again. **On a file system of another machine** (NFS, SMB, FUSE, Ceph, AFS, 9p, by
  `statfs`) the write-ahead log is not used, since its index is memory shared within one machine:
  the rollback journal is, which is as safe, only without readers beside a writer: they wait for
  each other, up to 30 seconds instead of five, since the longest write measured took 6.7. Refusing
  would have shut out networked home folders. The lock is as good there as the file system's.
- **Renaming where the kernel cannot check** (2026-12-22). NFS, Ceph, 9p, eCryptfs and FUSE refuse
  `RENAME_NOREPLACE`, and an account could never open there. The file then gets its new name by a
  hard link, which never replaces a file either, and loses the old one; a crash between the two
  leaves both names on one file, and the next open undoes or finishes it. Where there are no hard
  links either, the name is looked at first and then renamed to, which is safe because the folder
  is the user's alone and the account is locked. Tested at every step both ways, and on a real
  sshfs mount with hard links and without; on NFS, Ceph, 9p and eCryptfs not yet.
- **Removing an account** is `Store::delete`: under the lock, the copies set aside, the database
  with SQLite's files, and the lock file last, since all of them hold names of the user's files.
  Deleting what is not there succeeds, so it is called again until it does. The account inside the
  file is checked first, as at opening: another account's or another program's file stays, with
  everything beside it, and the core stops trying (it would never end). A file that cannot be read is deleted (decided 2026-12-22): it is under the
  account's name, and keeping it would keep the names of the user's files after they asked for
  them to go, with nothing in the app left to remove it.
- **Each connection:** the write-ahead log, so the daemon answers D-Bus calls from a read-only
  connection (`Store::reader`) while the engine writes; `synchronous = FULL`, because every plan
  step is recorded before it runs and that record must survive a power cut (with the log,
  `NORMAL` can lose the last commits); foreign keys on, every table `STRICT`; defensive mode, no
  double-quoted strings, an untrusted schema, `cell_size_check`; `secure_delete`, so a removed
  row (an upload address, M4) is overwritten; a five-second busy wait; the log cut back to 32 MiB
  after a checkpoint.
- **Schema and migrations:** `PRAGMA application_id` marks the file as ours (`AsDr`) and
  `user_version` is the schema version. Each migration runs in one `IMMEDIATE` transaction with
  its version bump, so a crash leaves the version before or after it; a released migration is
  never edited (a test pins each one's fingerprint), a change is a new one. A database of a newer
  version is refused and left as it is (`Newer`), like the account file.
- **Creating, and the final name:** a new database is built as `<name>.new` with a rollback journal,
  synced, renamed into place with `RENAME_NOREPLACE`, and the folder synced, so the final name only
  ever holds a whole, initialised database; a `.new` left by a crash is removed at the next open,
  and nothing else ever is. SQLite files left without their database (`-wal`, `-shm`, `-journal`)
  are renamed aside as `.orphaned-<time>` before a new database takes the name: a log of another
  database would be replayed into it. Each database gets a random 128-bit id at creation
  (`DatabaseId`); the core keeps the last one it used for each account and gives it to
  `Store::open`, which then says `Lost` or `Exchanged` instead of passing for a new account's. A log
  without its database says `Lost` too.
- **Damage is set aside, never reset in silence.** Every open runs `PRAGMA integrity_check` and
  `foreign_key_check` (a few seconds once per start on a very large drive). Only SQLite's own
  verdict (`SQLITE_CORRUPT`, `SQLITE_NOTADB`), a failed check, a file under the final name that
  holds no Asya Drive data (an empty or truncated file), or a record it cannot read makes a file
  unreadable; it is then renamed, with its `-wal`, `-shm` and `-journal`, to
  `<name>.unreadable-<time>` (a number added rather than replace anything, and never earlier than
  the copies there are, whatever the clock says), a new database is made that records it replaced
  one (`Origin::ReplacedUnreadable`, kept across restarts), and the caller is told
  (`OpenEvent::Replaced`) to tell the user. Every other failure (I/O, a lock held past the busy
  wait, a full disk, permissions, a newer version, another program's or account's file) is an error
  that leaves its content as it was. **No step can lose that record** (decided 2026-12-22):
  exclusions and sync roots are nowhere else, so an account must never look new after a crash or on
  a full disk. The new database, with what it replaces written in it, is built and synced first;
  then the old one is renamed aside, then the new one into place. A full disk stops it before
  anything moved, and a database that is missing while a copy lies beside it was replaced, whatever
  moment the crash came at. Tests stop it at every step both ways. The checks run with SQLite's
  checkpoint at close turned off, which would otherwise delete the log of the file to be set aside.
  At most five copies are kept. The first to go are those that can be read far enough to show that
  they hold no choice of the user's, as a database made in place of another often does; of those
  that cannot be read the oldest stays, the one the user had when it began, and of those that show
  choices the newest (2026-12-22). An empty new database can never look like "everything was
  deleted": its base is empty, so no local file looks deleted (sync-safety, invariant 3: unknown
  base means both changed), and its remote tree is incomplete until a full enumeration ends
  (`TreeStatus::settled`), before which the engine plans nothing. Damage found while running
  (`SQLITE_CORRUPT`, or a value that breaks its type's rule) is `Error::Corrupt`: the account stops,
  and the next open checks the file and sets it aside if it is.
- **What this program could not read back is damage too** (2026-12-22). An id with a space in it or
  a text that is not UTF-8 passed SQLite's check at open and then failed at each use, for ever. Every
  rule that reading applies is now a `CHECK` of the schema, which `integrity_check` verifies, and
  every text is read once at open: the file is set aside there, like any damaged one.
- **The change feed, one page at a time:** each delta page is applied with its link in one
  `IMMEDIATE` transaction, all of it or nothing; a test kills a writer at random moments,
  mostly inside a page's transaction, and every time the database opens unharmed with the tree
  of exactly the pages its cursor names. The cursor is the next link while a sequence runs (so a
  long first enumeration resumes after a restart), the delta link at rest, or the start of a full
  enumeration; a page is applied only with the cursor it was fetched with (`StaleCursor`), so a
  page fetched before a restart or a resync can never land after it. The cursor carries the attempt
  it belongs to and only the database makes one (since 2026-12-22): a page fetched from the start,
  or with a delta link that is still the drive's, is refused too once the attempt is another. The
  old tree stays whole until a full enumeration ends. Each attempt at a sequence has
  a generation of its own (it goes up when a sequence completes or restarts and when a full
  enumeration begins), and every item carries the generation that last listed it, so a
  sequence's last page knows exactly what the sequence listed, and nothing listed only by an
  abandoned attempt counts. When a full enumeration completes, what it did not list becomes
  `missing`, never deleted by us: the engine compares it with the base under the safety limits.
  Why the resync happened (Graph's `resyncChangesApplyDifferences` or
  `resyncChangesUploadDifferences`; a `410 Gone` that does not say counts as the second, the
  more careful) is recorded with it and kept through the enumeration, restarts and crashes until
  the engine has compared the result with its base (`clear_resync`, refused while the
  enumeration runs); a second resync before that keeps the more careful kind. The same item may
  come more than once in a sequence, in one page or across pages: each entry is applied in
  order, so its last entry is what it is.
- **The engine plans only against a settled tree** (decided 2026-12-22). `TreePhase` is `First`
  (no enumeration has completed), `Resync`, `Changing` or `Settled`, and only `Settled` is what a
  completed sequence left. It is stored, because a restart hid it: after some pages of changes
  were applied and the sequence was restarted, the cursor was back at the delta link and the tree
  looked at rest, while a folder could show as deleted whose contents had been moved out of it
  first. An item that was created and deleted again, and that only an abandoned attempt listed,
  can stay in the tree until the next full enumeration: a `404` for it means it is gone, never
  that something was lost.
- **Silence is not a deletion** (decided 2026-12-22, corrected the same day). Two absences are our
  conclusion, not the drive's word: what went with a deleted folder (`WentWithFolder`) and what a
  full enumeration did not list (`Missing`). A drive that leaves an item out by mistake, or moves
  it while it is being listed, would have had it trashed. The first answer to that was to wait for
  one more sequence of changes. It proved nothing: a sequence lists what changed, so it is silent
  about an unchanged item however often it runs. Now both are **questions**, and only the drive can
  answer them: the daemon asks for the item by its id, and only proof that it is gone counts, which
  is a `404` that the provider's code has checked (§5, "One item by id"), never the bare status. A
  `403`, throttling, an error or no network is no answer.
  `SettledTree::fate` is what the engine asks: `Present`, `Gone` (the drive said so, in its feed or
  asked), `Ask` with the question, `Wait` (nothing may be done now) or `Unknown` (never listed,
  which is no deletion). A folder reported deleted
  waits until everything known in it is answered for (`held`), since trashing it trashes that. The
  cost is a request for each such item, and a second one as proof when it is gone, after a folder
  is deleted on a personal drive: bounded by what was in it, and paid once. `$batch` would put
  twenty into one call; the provider does not do that yet.
- **What was in a folder goes with it, however its end is learned** (2026-12-22, two cases found by
  the property test). A full enumeration can miss a folder and still list what is in it. When the
  folder above is then deleted, or the drive answers `404` for the missed one, nobody ever says what
  became of the items inside: they stayed there without a path for good. Both now go on through
  folders that were gone already, and what they find becomes a question, never a deletion. So
  answers can bring new questions (`Answered::questions`): the daemon reads them again until there
  are none.
- **An answer that comes late is not used** (2026-12-22, found in review). Asked, the drive says
  `404`; then a sequence lists a folder that was new or restored, with the item in it; recorded only
  now, the `404` would look newer than the folder, and the living file would be trashed. So a
  question holds the last sequence that listed anything (`listed_in`), and `record_answers` counts
  every answer to an older one as `outdated`, "it is there" as well as `404`: the item stays a
  question. Sequences that list nothing do not count. **For the daemon:** the change feed waits
  while it asks: read all questions, ask, record all the answers in one call, and only then apply
  the next page, or a busy drive would make every answer too old. One call, because each call that
  finds a folder there after all costs one full listing: folder by folder that is one each.
- **A deletion can go out of date** (2026-12-22, both cases found by the property test). An item
  reported deleted may be restored while the change feed is given up, and the enumeration after it
  may miss it. And an item may be moved into a folder nobody here saw, deleted and restored with it:
  the folder then arrives alone and looks like any new one. So `fate` asks again about a deletion
  from before the last full enumeration, or from before a sequence that listed a folder for the
  first time (`doubted_before`). `questions` lists of these only the folders that hold something the
  drive did list: there can be years of the others, and only those the base still has matter.
- **A root whose place another took is never gone and never asked about** (2026-12-22): its fate is
  `Wait`. A `404` for it would be true, and would send the whole sync folder to the trash. It is
  remembered for good (`was_root`), whatever facets the provider gives it later.
- **A folder that is there after all** may hold more that was left out, new items among it, so the
  drive is listed in full because of it; so it is for an item in a folder that nobody listed. Once
  for each item (`vouched`), or one that is left out of every listing would have the drive listed
  for ever.
- **Item ids are compared without regard to letter case** (2026-12-22). Graph writes a personal
  drive's ids in either case and takes either, so a delta that wrote a known id otherwise made a
  second item of it, and an answer that did never closed its question. The columns are `COLLATE
  NOCASE` and `ItemId` compares the same way. The first spelling of an id is kept and is the only
  one the database hands out, parents and the base included (a base id can come first, from the
  answer to an upload; it follows once the change feed lists the item), so the planner may compare
  what it reads byte for byte. Google's ids do tell the cases apart, but are long and random: two
  that differ in nothing else will not meet.
- **A drive that was replaced** is removed with `Store::remove_drive`, tree and exclusions, once no
  folder is bound to it. Its key is never given again, so a page or an answer still under way for
  it cannot reach the drive that took its place.
- **`Gone` speaks of where things are now, not of where they were at the last sync.** A folder can
  be gone while a file last synced in it lives in another folder: moved out, and then the folder
  deleted. **For the engine:** before a folder goes to the trash, everything the base has in it
  (`base_children`, all the way down) gets its own fate; what lives elsewhere is moved there first,
  what waits keeps the folder where it is, and only what is gone too goes with it.
- **Planning needs the settled tree's own type** (decided 2026-12-22): `Tree::settled(|tree| …)`
  checks and reads in one transaction and gives a `SettledTree`, which nothing else can make;
  otherwise it is `Error::NotSettled`. A check made before the reads could be out of date by then.
- **What comes back** (decided 2026-12-22). A folder restored from the recycle bin may be listed
  alone, and it was then shown empty for good. Bringing back all that went with it would be a
  guess: something deleted before the folder would return as an item that answers `404`, and
  something moved into it just before may be known only from a tombstone that does not say where it
  was (the property test found both). So when a sequence of changes brings back a folder that was
  gone before it, the drive is listed in full (`Applied::relisting`), unsettled until that ends.
  It costs a full enumeration for a rare event, and it counts on the ladder below: with a provider
  that does this in every sequence, the fourth waits as long as after giving up. A folder reported
  deleted and there within one sequence was there before, and is not one that came back. **Open:** a
  folder deleted and restored between two polls is listed like any folder that changed, since Graph
  has no sign for "restored". An earlier deletion in it then stays `Gone` though it came back.
  Doubting every deletion whenever any folder is listed would close that, but Graph lists the
  folders above everything that changes, so each poll would ask again about all deletions that wait
  for the user's yes. The live check on restored folders (§5) shows whether it can happen.
- **Contradictions are held back** (decided 2026-12-22): the provider lists an item in a folder it
  deleted, or in one it never listed. The item has no path and is reported (`FolderGone`,
  `FolderUnknown`), and every folder above it that is gone is `held`, looked for at the end of each
  sequence that listed anything.
- **One way out of every failure** (decided 2026-12-22). `Store::recover(drive, cursor, failure)`
  takes the cursor that failed (another one is `StaleCursor`: a late answer must not move the feed)
  and why: a refused link or a sequence without an end (`Error::Endless`: the next link is the one
  the page came from, or 100 pages in a row listed nothing new), a resync, a refused page, another
  root. A refused next link or page tries the sequence again, twice, then lists everything; a
  refused delta link, a resync or another root lists everything at once, as `UploadDifferences`
  unless the provider said otherwise. After three failures without a completed sequence of *changes*
  it gives up: the account stops with a report and tries again much later or when asked, as it does
  at once when the start itself is refused. One count for all of them, resyncs and folders that come
  back included, because one fault can show as each in turn; a full enumeration does not clear it,
  or a drive whose delta links never work would be listed at every check. It is stored, so
  restarting the program does not start it again. Nothing on it deletes an item.
- **A root with a new id** (decided 2026-12-22). A report
  ([#1890](https://github.com/OneDrive/onedrive-api-docs/issues/1890), open, not seen by us)
  describes personal drives whose root id changed. A full enumeration takes it in: the new root
  takes the place of one this attempt has not listed, which becomes missing; two roots in one
  attempt are still refused, and a change sequence that lists another root is `Error::RootReplaced`,
  answered with a resync as `UploadDifferences`. Every item may have a new id with it. **For the
  engine (M3, M4):** then everything in the base is missing and everything in the drive is new,
  though nothing changed. So after a resync, missing items are matched with new ones by path and
  hash and their base is carried over before anything is planned; nothing is deleted locally or
  remotely on the strength of a missing id, and the safety limits count what is left. The exclusions
  and `sync_root.remote_folder_id` are ids too: they are carried over by path, and a sync root whose
  remote folder is missing stops and is bound again, never taken for an emptied folder.
- **Unusable items** (decided 2026-12-22; §5 says which they are) are kept with a kind that names
  the reason. They are listed, so never missing. Neither an unusable item nor anything below an
  unusable folder has a path: no name we could give the folder would be the user's, and its children
  must not appear anywhere else. They are left out of listings, lookups and totals, and
  `Outline::held_back` reports each with how many items it holds back (`Tree::describe` adds its
  name and its parent's path, for as many as are shown). An item without a usable parent forgets its
  last one, so deleting the folder it was last seen in does not delete it; a tombstone of its own
  does. A personal drive that deletes the folder and does not mention the item therefore leaves it
  reported, held back, until the next full enumeration: too long rather than deleted on a guess (the
  property test pins exactly which items). **For the engine:** an item with a base that is present
  without a path is neither deleted nor changed: its local copy stays as it is, its uploads wait,
  and it is reported until the provider describes it again.
- **One state per read** (decided 2026-12-22): each method of `Tree` reads in one transaction, and
  `Tree::consistent` puts several reads on one state, so a listing answered while a page is applied
  never mixes two revisions. A folder's file sizes are added in floating point (exact to 8 PiB) and
  rounded, and totals stop at the largest number: SQLite's integer `sum` fails when it overflows,
  so two absurd sizes would have made every listing of the drive fail.
- **Deletions and the tree's shape:** a deleted item stays as a tombstone that keeps its last known
  name, parent and content (work drives leave the name out). Personal drives report only a deleted
  folder, not what was in it, and Graph promises no order within a sequence: the folder's tombstone
  can come pages before the entry that moved a subfolder out of it first. So a tombstone deletes
  nothing below it at once; when the sequence's last page is applied, what is still present below a
  folder the sequence reported deleted went with it, except what the sequence listed itself (moved
  out, or listed as present there) and what is below that. Until then those items are present
  without a path, like a child whose parent has not arrived. (The first version deleted below a
  tombstone at once; the property test found the order that lost a moved folder's contents,
  2026-12-15.) An item restored from the recycle bin comes back by its id. Parents have no foreign
  key: within a sequence a child may arrive before its parent and a move may briefly close a loop.
  So every walk is bounded (2048 levels, the most a path within `PATH_MAX` can have) and only items
  joined to the root through present items have a path; after a completed sequence of a consistent
  drive the only others are the unusable items and what is below them. A page that breaks a rule
  (two roots, an item given as usable that is its own parent or has none, a size beyond any file) is
  refused whole. A drive's root is never lost: a page that ends with it deleted or listed as another
  kind, and the last page of a full enumeration that did not list it, are refused too (the fuzz
  target checks that no accepted page ever loses the root); taking them would leave every item
  without a path. Names are stored as the provider sent them, two siblings of one name included (a
  path lookup then answers `Ambiguous`, never a guess). `lookup_any_case` is for paths a person
  types: byte for byte first, then ignoring upper and lower case as OneDrive does, `Ambiguous` when
  several match (2026-12-22). The local side decides what Linux can hold (above, "Names one side
  cannot hold").
- **The folder tree for selective sync:** a level is a folder's subfolders, whether each has
  subfolders of its own, and the files directly in it ("Files outside folders" at the root). What
  everything below a folder adds up to is separate (decided 2026-12-22): `Tree::outline` works out
  every folder's totals, the summary and what is held back in one pass over an index, and the daemon
  keeps it while the drive's `revision` is the same (each page and each change of the exclusions
  moves it). Before, a level summed everything below it by a recursive query whose plan read the
  whole drive for every folder: at 500,000 items it did not end in five minutes. Now every query
  that walks the tree names its index after a `CROSS JOIN`, since SQLite without statistics chooses
  wrongly and `ANALYZE` would have to be kept up; tests check each query's plan. **Measured**
  (2026-12-22, release build, 500,000 items in 50,000 folders, a busy desktop): two levels 0.5 ms,
  the outline 0.13 s, a sequence with one change 46 ms, an empty one 0.2 ms, the first enumeration's
  2,501 pages 3.2 s, a full enumeration that lists only the root 1.5 s
  (`ASYA_DRIVE_STATE_LARGE=500000`, `tests/large.rs`). The tree's summary also counts what is kept
  (not under an excluded folder). Packages (Graph's `package` facet, such as `OneNote` notebooks),
  shortcuts to another drive's folder (the `remoteItem` facet, "Add to my files"; their content is
  not in this drive's change feed) and items with no facet this version knows are kept with a path,
  so a page stays whole, but are neither files nor folders there. Exclusions are stored by folder
  id, so a rename or a move keeps them; only present folders other than the root can be excluded, or
  ones excluded already whatever became of them since (2026-12-22: a folder that cannot be used for
  now must not stop the user from changing the others), and a list with any other id is refused
  whole. Storing them removes nothing: that is the engine's, under "Excluding a folder" above.
- **Sync roots and the base** (kept now, used from M3): a root is a local folder bound to a drive
  folder, with its path as bytes and its identity, unique per drive folder and per path. A base
  item is what both sides had at its last sync: the remote id, parent, name, kind, size, hash,
  tags and time, and the local identity, size and modification time. Base items are found by
  id, by parent and by local identity; a hard link's paths share an identity, and the same inode
  with another birth time is another file.
- **The boundary with the provider:** `asya-drive-state` has its own types (`DeltaPage`,
  `DeltaItem`, `RemoteEntry`, `Tombstone`, `ItemKind`, `ResyncKind`) and does not depend on
  `asya-drive-onedrive`, nor the provider on it: the database serves Google Drive too (G2) with
  the same tables, and the provider crate stays free of SQLite. The engine (`crates/sync`) maps
  one to the other, field by field, and the mapping cannot fail: the provider's ids and links
  are checked against the same limits (1 to 512 bytes of visible ASCII; links up to 16 KiB), and
  what is wrong with a name or a parent is a value of its own on both sides (`Unusable`). A
  shortcut (`remoteItem`) and an item with no known facet keep kinds of their own, shown but
  never entered or synced; a tombstone of unknown kind has no kind (it keeps the last known
  one); a missing or malformed hash is no hash (unknown, never equal or different); a folder's
  child count is not kept (counts come from the tree). The provider checks a link's host
  before it sends the account's token to it.
- **Blocking:** every call blocks; the daemon runs the account's `Store` on a thread of its own or
  in `spawn_blocking`, and answers D-Bus calls from a `Reader`. One `Store` per account at a time:
  the daemon's bus name is the lock.
- **Tests:** scripted scenarios against a database in a temporary folder; property tests against
  a model drive (random creates, renames, moves, edits, deletions, restores, resyncs with and
  without new ids, items that become unusable, and attempts abandoned part way, sent in
  random order and random pages, with or without the children of a deleted folder), checking
  that the database holds exactly the model's tree, that page by page equals all at once, and
  that the readers keep their rules mid-sequence; the crash test above; corruption, permission and
  migration tests; and the `delta_sequence` fuzz target (`crates/state/fuzz`).

## 7. Files on demand

In the first release, on all three systems (the owner, 2026-12-30; until then phase 3, on Linux only). Not built
yet. A file is shown with its name, size and time, and its content comes down when a program opens it.

**One idea for the three systems: the online-only file.** The engine, the planner and the database know one new
state of a local file, "online only: item X in version V". How a system shows such a file sits behind one interface
in `crates/local`; the planner never learns which system it is.

Rules, each with tests that try to break it (§6 comes first):

1. **An online-only file is never content.** It is not hashed, uploaded, kept as a conflict copy or taken as proof
   that a version is still here. A read that cannot be answered fails with an error; it never gives zeros or a part.
2. **The mark counts only with the base.** A file is online only when the system's mark and our database both say
   so, for the same item and version. When they disagree nothing is deleted or sent, and the item is looked at anew.
   What would be deleted once they agree counts for the safety stop at once. While a stop holds everything else back,
   only the steps that make them agree are done.
3. **Deleting, renaming and moving it are the user's doing** and go to the drive as for any file: to its recycle bin,
   counted by the safety stop. When it was deleted on the drive, the stop says how many of its files are online only.
   "Bring them back" (and "Keep them here" in download-only) has nothing here to bring back for these: they stay, each
   told as online only with nothing on the drive, until the drive has them again under the same id. Only "Delete" takes
   them away.
4. **Writing first fetches the whole file**, except when it is cut to nothing. From then on it is an ordinary
   changed file.
5. **Space is freed only for what the drive has.** Right before, the content here is compared by hash with the version
   the drive names now, the file is held against writers, and it is checked again after. A changed, open or unsent
   file, or one marked "Always keep on this device", stays. When the drive has a newer version, that is not downloaded
   only to be freed: the content here has to be what was synced, by hash, and the file then stands for the newer one. A
   file with several hard links is exchanged for one that stands for it, never emptied in place, which would take the
   content from its other names too.
6. **A new version on the drive** changes the shown size and time of an online-only file and fetches nothing. A fetch
   under way of the older version ends with an error, never with a mixture of the two.
7. **Our service not running is never an empty folder.** Missing files count as deleted only while the mechanism is
   known to be up; the engine looks at its own storage, not through the mount.
8. **Turning it off** fetches everything first, after the check for free space. Uninstalling leaves no online-only
   file that can only fail: the user is told what is online only, and that it stays on the drive.
9. **Fetching for reading goes before the plan's transfers** and can be cancelled. Our own scans and hashes never
   cause a fetch.
10. **Looking at a folder downloads nothing** (the owner, 2026-12-30). Listing it, and the previews, search index and
   file-type guesses that programs make on their own, get an error at once for an online-only file, and the file manager
   shows the file's ordinary icon. Only a program the user opens the file with fetches it. When it can't be told
   which of the two it is, the file is fetched: a file that doesn't open is worse than one download too many. On Linux two
   more are refused (2026-12-30, found in review): the file manager that reads `.hidden` or `.directory` to show the
   folder it is in, as in a shared folder these are other people's files of any size; and **programs made for backups**
   (restic, Borg, rclone and others, `callers.rs`). Whoever chose "when opened" doesn't want everything downloaded, and a
   backup that is refused reports the file, where one that got nothing would keep it empty and say nothing. `rsync`,
   `tar`, `cp` and `grep` go on fetching, unless a backup program started them. A backup that reads the hidden storage
   folder finds the online-only files empty there; nothing can tell it.
11. **What came keeps the time it showed** (2026-12-30, found by the simulation). A fetched file has the drive's time
   of its last change, never the moment it came. Otherwise a program that writes in that very moment, and as many bytes,
   leaves size and time as the database knows them; nobody sees the edit, and the drive's next version takes its
   place.
12. **A lost mark takes nothing away.** The empty file the base knows, by identity, size and time, still stands for its
   item wherever it was moved. And while a scan did not see everything, another file in its place is no new version of
   it: the content is on the drive alone.
13. **A file that is filled in place** (Windows) has the size and time it had while it was empty. So the scan asks the
   system whether it is whole and unchanged, and tells the base when the record of its coming was lost. Without that,
   and without a hash from the drive, the file is fetched again and what is there is kept beside it if it differs.
14. **An online-only file is held while it is marked anew or removed** (2026-12-30, found in review): against every program
   that opens it or writes to it, from the last check until the mark is set and recorded or the file is gone. Otherwise a
   program fetches it and writes in that moment, and its edit is marked as "no content" or deleted without the trash.
   Where the system can't hold it, it is moved aside, looked at once more there, and put back when it has a content or
   no mark.
15. **An older plan never overwrites what a program did** (2026-12-30, found in review). Whoever lets a program fetch a
   file or cut it to nothing writes that into the base, for the latter before the mark goes and once more after. A step
   on such a file is recorded only if the base still says what the plan was made with, and the mark is still there where
   that is all it records: compared and written in one transaction. Else the drive's old content would come back in the
   place of what the user left.
16. **The later wish holds.** "Free up space" or "Download now" for a folder ends the earlier one-time wishes for what is
   in it. A wish ends when it is done or can't be done; it never waits for good.
17. **A mark from elsewhere means nothing** (2026-12-30, found in review). An archive, a backup or another program can
   bring our attributes along on a file with a content. So a folder that is taken into the storage first loses all
   attributes that begin with `user.asya-drive.`, on every file and folder in it; and before anything of a marked file is
   changed, the database is asked whether it knows this very file with this mark. If not, opening it fails and its bytes
   stay.
18. **The scan takes a marked file for online only whatever its size is.** A crash during a fetch leaves a part of the
   content in it. That is only space, and the next fetch begins from nothing.
19. **"Restore" in the desktop's trash restores an online-only file too** (2026-12-30, found by hand). On Google Drive the
   engine takes its item out of the drive's trash, with the trashed folders of ours above it, and the item then follows to
   where the file lies now. That is done only when Google had answered that our request put the item there
   (`own_trash`, kept in the state database, so also a day and a restart later); what anybody else deleted, or what no
   answer came for, is never brought back. In those cases, when Google refuses, while only downloading, and on
   OneDrive, which has no such request for every account, the file stays and the user is told (`Group::OnlineGone`).
   - A program that opens the file before the item is out waits for it (2026-12-31), at most 20 seconds and as long as the
     program does. Whoever shows the folder asks `Supply::when_known` before it touches a byte of the file (rule 17). It
     waits only for an item that is in the trash by our own request, only while an engine runs, and not after the engine
     found that the item stays there (`Supply::stays_gone`): every other file is answered at once. The wait takes no thread
     of the mount's and no turn of a download, and it asks the engine to look at the folder. While the drive can't be
     reached nobody waits: the first cycle that ends for that says so to the supply, until the drive answers again.
   - While a folder above the item stays in the trash, because somebody else put it there or Google does not give it
     back, the item is not asked for: Google would put it somewhere else, and it would look as if a folder of ours had
     taken it along.
   - Without an answer Google is asked once what became of the item, and else again after a minute, then ever more
     rarely. What it refused is asked for again after an hour, then ever more rarely.
   - One cycle takes at most 50 files out (`AT_ONCE`), and the next goes on.
   - A copy that has the mark too and was here all the time stands for the item once the file itself goes: that is a
     move, and nothing goes to the trash.
   - **Known limits:** when the program ends between Google's answer and its record, the item is out at its old place,
     and a file that was put back somewhere else goes there. And when somebody takes the item out and deletes it again
     between two looks of the engine, that looks as if nothing had happened: it still counts as put there by us, and
     comes back with the file. In neither case is a content lost.
   - **An older version** (2026-12-31). A file that went to the trash here unread may come back after its item was edited:
     it then stands for a version that only the drive's history has, also when the edit was made here and went up after it
     was back: only the item's own file can have its content fetched. It is not fetched from there, and the user is told of
     which file it is an older version and where that may still be (`Group::OnlineUnknown`, its details). Microsoft
     gives such a content with the permission we have
     ([`driveItemVersion` content](https://learn.microsoft.com/en-us/graph/api/driveitemversion-get-contents)). Google gives
     only revisions marked "Keep Forever", which would be a change in the user's drive for every look, and purges the others,
     typically after 30 days ([revisions](https://developers.google.com/workspace/drive/api/guides/manage-revisions)). Neither
     says which of its versions had the tag or hash the mark names without more requests, and one that is not certainly the
     right one may not be shown.
20. **New online-only files are made in groups** (2026-12-31), 50 at a time. Adding a drive makes one for every file in it, and
   by itself each waited seven times for the disk: for its mark, its content twice, its folder, the journal twice and the
   database. Now each of these is written once for the group, in the order of one file:
   1. the lines of the journal, in one transaction;
   2. the empty files under temporary names, with mark, time and permissions, and then **all of them to the disk**;
   3. their real names, and then each folder to the disk;
   4. the journal's lines are closed, in one transaction;
   5. the base, in one transaction, in which each file is compared by itself (rule 15).

   A file gets its name only after its mark is on the disk, so a power cut leaves no empty file without a mark under a real
   name. The base says that a file is there only after its name is on the disk, so none looks deleted afterwards. What a crash
   leaves is what it left before: an empty temporary file that the journal knows, or a marked file the base does not know
   yet, which the next plan records. One file that can't be made costs the others nothing. From eight files on, Linux writes
   the whole file system once (`syncfs`) in place of each file, which also reports what could not be written; the other
   systems have no such call and write each file, once. **Only on a file system that is known to do it**: ext4, Btrfs,
   bcachefs, XFS, F2FS, tmpfs and ramfs, read in the kernel's source (6.12). The kernel answers `syncfs` with success also
   where nothing was written: `fuse_sync_fs` asks only a server of virtiofs, so on `fuseblk`, sshfs or gocryptfs nothing
   happens. `statfs` says once for a group which one it is, and on any other each file is written by itself. ext4 and F2FS
   also say yes after they shut down for an error, so one file gets an `fsync` after it, which tells that. (No sync folder
   can be on FUSE, §8; this does not count on it.)

   Counted by reading the code, not measured: on Linux, seven waits for each file became five for a group in one folder, and one more
   for each further folder.
   The log says at the level `debug` how long each group took in the files and in the databases ("online-only files were made").

**Known limit:** when the mark and the database are lost together, an empty file is all there is, and nothing tells it
from one the user made. The same when a file whose mark was lost goes to the desktop's trash and comes back after the
database has forgotten it. It is uploaded as an ordinary new empty file, or beside the drive's file as a conflict copy;
nothing on the drive is overwritten or deleted by it.

**Linux: FUSE** (`crates/vfs`, `fuser`), in the .rpm and .deb only; the Flatpak says why it lacks it. The sync folder
is the mount; what is here lies in a storage folder of ours (0700) on the same file system, where the engine scans
and writes. An online-only file is there as an empty file with an extended attribute naming the item and version.
Mounted without `allow_other` or `allow_root`, with `default_permissions`. While it is not mounted the place is a
folder without write permission, so nothing can be saved below the mount by mistake; all it holds is one read-only
text of ours that says where the files are (DESIGN §20.7), which is never synced or counted. The daemon's
`NoNewPrivileges=yes` stops the setuid `fusermount3`: a small program in a unit of its own, `asya-drive-mount`, makes
the mount and hands the open `/dev/fuse` to the daemon over D-Bus. It serves only the process that `OwnerCheck` proves
to be the user's daemon, mounts only on an empty folder that was prepared and marked for it, reads no file and opens
no network connection. Nothing enforces the last two: in a user unit every such option also switches
`NoNewPrivileges` on. A folder synced before is moved into the storage by renaming, one recorded step that a crash can finish
or take back.

How the mount works (decided 2026-12-30, in `crates/vfs`):

- **The whole file, at `open`.** Not by ranges and not at the first read: a program gets a plain error or the whole
  file, never a part, two versions or a `SIGBUS` in a memory map. `O_TRUNC` and cutting to nothing fetch nothing;
  opening for writing, another length and another time fetch first.
- **One gate for each file.** Whoever opens a file, cuts it or changes its time passes it, and so does a fetch, which
  begins only when no cut is under way and ends before one begins. **The engine holds a file** (`Served::hold`) only
  while no program has it open; programs that come then wait at the gate, without a thread. While it is held it is
  freed, marked anew or removed, each with one more look at its mark (for freeing: identity, size, times and the number
  of names) right before. A write lease keeps those out that open the file in the storage itself, for the 45 seconds
  the kernel grants. The hold ends after the database has it. A file with several hard links is not freed in place.
- **What the kernel was told has to be true.** If the version changed between its look at a file and the opening, or the
  file has lost its last name, the answer is `ESTALE`, and the kernel looks again. What is appended goes to the real
  end of the file.
- **The mark is the commit.** The content goes into the marked file itself, so its inode, permissions and hard links
  stay. Then its time, `fsync`, and last the mark goes, only if it is still the one that was fetched for;
  this is on the disk before any program gets the file, so a power cut can't bring the mark back over an edit. The
  database is told before a cut takes a mark away, and after (rule 15).
- **Nobody waits but who opened it.** A waiting `open` holds no thread and no lock; what waits for the disk is done by at
  most 32 threads. A fetch ends 5 seconds after the last program that waits was stopped, so that one that only got a
  signal and asks again goes on with it, and after 60 seconds without a byte; the time before its turn doesn't count.
- **Room on the disk** is taken when a fetch has its turn, not while it waits for it, and as much is left to other
  programs as for the engine's own downloads (a hundredth of the disk, at most 1 GiB).
- **Limits.** The daemon raises its limit of open files to the hard one at its start. Programs may have an eighth of it
  open through all mounts together, then they get `ENFILE`.
- **Who asks is looked up beside everything else**, on a few threads of its own and for two seconds at most: a program can
  make the look at itself hang. After that it can't be told, and the file is fetched.
- **The sync folder's own permissions stay as they are.** A `chmod` or `chown` of it is taken and changes nothing: it would
  open the storage folder to others, past the mount.
- **Numbers and locks.** A file has its inode number of the storage, and its birth time tells it from a later one with
  the same number. Locks are the kernel's and hold among the programs of this computer. Attributes of ours can't
  be seen or set through the mount, and the root's marker and temporary files are not there, the marker also not under
  another spelling in a folder that makes no difference between upper and lower case.
- **The kernel asks again for every file and folder** (no caching of names and sizes): the engine replaces them below the
  mount, and a remembered name would write into the one that is in the trash already.
- **When the daemon dies**, open files give errors: their content is not kept by anybody else. The mounting program sees
  it, unmounts, so the place shows its text again, and ends, so that an upgrade brings a new one. A mount that was left all the same is taken away before the next.
  **What a program had changed in a memory map** and the kernel had not written yet is lost then, as in a power cut: that is
  about the last half minute, unless the program asked for it to be written (`msync`, `fsync`). What is written in the
  ordinary way is in the storage at once and stays.
- **Stopping:** fetches first, then a lazy unmount, which no open file can hold up; then the kernel is made to write what
  programs changed in memory maps (`Served::end`); what is still open is served until it is closed or the daemon ends,
  and right before that end the maps are written once more (`Served::write_back`). For each file, as `syncfs` waits for
  nothing on FUSE. Both have a time limit; when the last one runs out, the connection is cut, so that the daemon can end.
  When the folder can't be unmounted (something else lies over it), it is served as before and fetches again.
- **A mount that is over changes no online-only file**, though a program may still sit in it: the next mount may be fetching
  that very file. Cutting it gives `ECANCELED`.
- **Only our own mount is unmounted**, found by its device number wherever its folder is now, and only while nothing of
  others lies over it: `fusermount3` knows it by its path alone.
- **The place is writable for a moment.** `fusermount3` mounts only on a folder its user may write to, so the program
  opens it right before (0700) and closes it right after (0500). Then it looks into the covered folder once more; if
  something was saved there meanwhile, or the mount went to another folder that had just taken the name, it unmounts and says so.
- **Both sides check each other.** The daemon asks only the main process of the installed `asya-drive-mount.service`, by
  its unique name, takes nothing but an open `/dev/fuse`, and looks whether the mount is really there before it serves.
- **Paths of the engine** are walked name by name, each without following a link: `openat2` is forbidden to the daemon.
- **An empty folder that can't be deleted** has a file of ours in it that is being written. The answer is "in use"
  (`EBUSY`), not "not empty".
- **Who looks and who opens** (rule 10) is told by the program that asks and those that started it, from a table in
  `callers.rs`. Refused with `EACCES`: with `EPERM`, GIO would try again in a way that fetches. KDE takes a mount of
  the type `fuse.` something for remote and makes no previews there by itself; GNOME knows no such thing.
- **`user.asya-drive.state`** answers the file managers' add-ons (DESIGN §20.12) from memory and for everybody. What the
  mount can't know (always kept, not synced, a whole folder) the engine supplies through `Contents::state`.

**The file managers on Linux** (the owner, 2026-12-30). On Windows and macOS the system brings the menu and the marks. For
Dolphin and GNOME Files there are optional add-ons, in packages of their own: "Download now" (once), "Always keep on
this device" and "Free up space" on a right click, for one or several files and folders, only inside a folder whose
files download when opened, and a mark for online only, on this computer and always kept where the file manager lets an
add-on show one. An add-on holds no logic: it asks and tells the daemon through our own program, waits for nothing on
the file manager's thread (Dolphin's menu alone waits, for at most 50 ms), and causes no fetch.

**Windows: the Cloud Files API** (`cfapi`, Windows 10 1709 or newer, NTFS only). The system keeps the placeholders
and shows its own marks and its "Always keep on this device" and "Free up space" in Explorer. The provider answers
`FETCH_DATA`; every request has 60 s, which each answer renews. In-sync state, USN and an exclusive handle guard
rule 5. Tried on Windows 11 (build 26100) with a small program of ours (2026-12-30):

- It works for an ordinary user with an unsigned program that is in no package.
- Listing a folder fetches nothing. A request names the program that reads, so rule 10 can be kept.
- A read fails with an error, never with zeros, when the fetch fails and when the provider doesn't run.
- An edit by another program takes the in-sync state away, and freeing is then refused (`0x80070179`). **An edit by
  the provider's own process does not**, and freeing then drops it: the daemon counts what it writes itself as
  unsent until it says otherwise, and compares the hash before it frees, whatever the system says.
- `CfUnregisterSyncRoot` **removes every online-only file** and keeps those that are here, edited ones too. The root is
  therefore scanned with that in mind: files gone after a lost registration are no deletions, and the root is
  registered again before anything is planned.
- `attrib +p` ("Always keep on this device") sets the pin state and fetches nothing: the provider does that.

How it is done (2026-12-30, `crates/cloud-files` and `crates/core/src/placeholders.rs`; written from Microsoft's documentation and
not tried yet: ROADMAP, F3):

- **Nothing is moved.** The folder the user knows holds the files; it is registered with the policy "the whole file before
  the first read", and every name is there from the beginning, so listing asks nobody. Windows is not allowed to free space by
  itself, as it would do so for every file it takes for in sync.
- **The mark is the placeholder's identity** (item, version, size, time and a sum). What decides is what is on the disk: a file that
  came keeps its mark and is an ordinary one from the last byte on. So no step has to follow a download that a crash could
  come before. **Online only is only what reading would fetch** (the two recall attributes; not `OFFLINE`, which any program
  can set). Fewer bytes on the disk than the file
  shows are no proof: a tiny, compressed or sparse file may say so too. Where the two do not go together, or somebody
  wrote into a file that is not whole, the file is told to the user and nothing is done with it.
- **A content waits beside the file** until all of it is here and its hash is right, and only then goes to Windows. The
  daemon says every ten seconds that it goes on (`CfReportProviderProgress`), or Windows would give up after sixty. Before it begins
  there has to be room where it waits and in its file, twice the size on one disk, beside what the folder's other downloads
  still need; and 1 % of each disk, at most 1 GiB, stays free.
- **A file is held with a handle that shares nothing**, not with an oplock, which the next program would break in the middle.
  A program that comes meanwhile is told that the file is in use. Such a handle does not show that a program still writes
  through a map of the file whose own handle it has closed. Windows is expected to refuse to empty a mapped file; beside that no
  file is freed within two minutes of its last change, and the engine waits for that before it reads the file
  (`Placeholders::quiet_before_freeing`). A map written to after a longer pause is the part that is left, and is on
  the list of what is tried.
- **A file that is to stand for another version** first says that what is in it is of nobody ("unsettled"), is then emptied, and
  gets the mark last: should Windows show what a file grew by as zeros, they are never taken for a content. No program can open a
  file that a crash left in between, so the engine is told a version of it that no drive has, and marks it again in the next
  cycle. The same goes for one that was half emptied: Windows says that nobody wrote to it, so what is left in it is the drive's.
  It says so by calling the file in sync. That it counted no edited byte is not enough: then only the state database, which knows
  the file as online only with this mark, or the hash allows the file to be emptied. Else it is told to the user.
- **A lost registration is no deletion.** Before a folder is registered anew its marker says that the last cycle did not
  finish (`SyncRoot::leave_unfinished`), and in such a cycle nothing missing counts as deleted. It is on the disk before Windows
  is asked, so a crash changes nothing. The same is done before every end of a registration.
- **It can be lost while the daemon runs**: any program of the user's may take it back. So the engine asks whether the folder is
  still registered (`Placeholders::is_up`) before it looks at the folder, after the scan before anything missing counts, and
  right before each deletion on the drive, after the missing file was looked for once more. **The files may go before the
  registration does**, so that question alone can come too early. An online-only file that is missing is therefore deleted on the
  drive only after two whole looks at the folder at least a minute apart, when no other online-only file went in between
  (each new one begins the minute again) and the folder was registered at both (`crates/engine/src/missing.rs`,
  `Placeholders::are_in_the_users_folder`). The minute is kept in memory and begins anew after a start. A folder waits
  for what is in it. A file whose content was here waits for nothing: Windows leaves it. On "no" the engine writes the
  unfinished cycle into the marker and stops, the old connection ends, and the host shows the folder again. On Linux and macOS the
  engine works in a storage folder of our own, from which nothing goes with the mount or the view, so there it is always up.
- **Previews, the search index and backups are refused** by the name of the program: Windows' own ones only from Windows' folder,
  backup programs wherever they are, the same as on Linux, and Windows' own backups (`wbengine.exe`, File History). Windows names
  only the program that asks. **What a backup program starts to read for it is not recognised, nor a backup that is a script
  running in an interpreter**; on Linux both are. Our own process fetches nothing by reading.
- **Refused before anything is changed:** Windows before 10 1709 (`cldapi.dll` is loaded while the program runs, so it still
  starts there), a disk that is not NTFS or is on another computer, and a folder in one another program keeps in sync.
- **Explorer's menu and our own window say the same.** The wishes in the state database are the truth, and Explorer's pins follow
  them (`crates/engine/src/pins.rs`). For each pin the database has what was there at the last look and what is being written; a
  pin that is neither is a word of the user's, whenever they said it, and becomes a wish with the limits of our window, in the same
  transaction in which it is written down. So there is no circle: a wish changes only by a word, and what we write is never one. When a
  kept file is made to stand for another version its pin has to go for a moment, which is written down before; after a crash it
  comes back. Letting a folder go in Explorer also lets go what was kept in it, as Explorer takes their pins away too. A file
  that can show no pin for a while (Windows forgot it, and it was edited) is written down as that, and a pin missing later is no
  word. What is not carried out shows again at once, and a notification says why, once for all that is said within a minute (DESIGN §20.5).
  **A known limit:** Windows has no call that sets a pin only if it is still the one that was read. A word said in the
  moment between our look and our writing (`show_pin`, and `renew` for a kept file) is overwritten, and has to be said again. It
  costs no content: a file is freed only for a wish in the database.
- **A synced file is told to Windows as in sync** only when its bytes were read since anything of it changed, and are what the
  base and the drive have. Who writes to it in between moves a time that no program can set, and then it is not told. Folders
  are told too, or they could have no pin.
- **Going back to an ordinary folder is refused while a file is online only that the state database knows.** One it does not know
  holds nobody's content; it goes with the registration, after it is written down that nothing missing was deleted. Every file is
  asked, as an empty one that is online only has no attribute that says so. **Neither going back nor leaving is done while a file that is
  not whole has something in it that somebody wrote**: Windows would remove it, and it is nowhere else. The message names the file.
- **Our name and icon** are in Windows' list of such folders (`SyncRootManager`), one entry per user and folder. Without the right
  to write there the folder works the same under its own name. The name is "Asya Drive - {folder}", so that the folders of several
  accounts and libraries can be told apart.
- **`crates/local` tells a file without its content from any other special item** only for a sync root that has such files; an
  open one is never read. A placeholder whose content is here is an ordinary file, as in a folder inside OneDrive's.

**macOS: File Provider** (`NSFileProviderReplicatedExtension`, macOS 13 and later; `crates/file-provider`,
`macos/file-provider`, `crates/core/src/provided.rs`, `on_demand/moves_macos.rs`; written 2026-12-30, neither built nor tried). macOS keeps the folder a person
sees, below `~/Library/CloudStorage`, and a copy of its own of what is in it.

- **The folder in Finder is never the sync folder.** The engine syncs a storage folder of ours with the same marks as on
  Linux, and the system's copy is only another program that reads and writes there. So the engine's model, its base and its
  safety stop are the same on every system, and what macOS shows can be lost without losing a file. On APFS a content goes from
  one to the other as a clone, which takes no space; on another disk it is copied.
- **All decisions are in Rust**, in `crates/file-provider`, which runs its tests on Linux too. The extension passes on what it is asked, and
  holds no file and no secret. It is written in **Swift**: the class macOS starts has to be one of Apple's kind with some fifteen
  callbacks, Swift comes with the system, and a second Rust runtime in the sandbox would bring nothing. The daemon's end is
  Objective-C (`link.m`), as `NSXPCConnection` takes only protocols that clang wrote.
- **The daemon connects to the extension, not the other way round**: through a service of the extension
  (`NSFileProviderServicing`, restricted), which macOS hands only to programs that may manage the folder. So the extension needs no
  network, no file outside its sandbox and no shared folder. Started while nobody is connected, it posts a notification without a content,
  and the daemon comes. Each end checks the other: the extension takes only this user's process whose signature is the daemon's, as
  written into its `Info.plist` when the app is signed; the daemon only the extension in its own app. Messages are JSON with
  at most one open file; `tests/messages.json` holds one of each, for both sides' tests.
- **An item is known by a number of our own index**, not by its id on the drive, which a new file does not have. The index has a
  name of its own (the epoch). An item of another epoch is never "gone": macOS is asked to offer everything anew.
- **A version is that of the content**: fetching a file or giving its space back changes none, so macOS drops and asks for nothing.

What can end in the middle, and what is there then:

| The end comes | What is there | What happens next |
| --- | --- | --- |
| before an edit is on the disk in the storage folder | the old version; the edit in macOS' copy | macOS was not told "done" and sends it again |
| after it, before macOS hears of it | the edit | it is sent again, found to be the same, and nothing is written |
| while a content is fetched | the marked file, partly filled | the mark still says that it has none; the next fetch begins anew |
| while a deleted item is taken away | it lies beside the storage folder | it goes to the Trash at the next start, never away for good, as nobody knows any more whether it was looked at once more |
| the daemon is not there | both copies | macOS shows what it has, and waits; what programs change is sent later |
| the index is lost | the storage folder | macOS offers all it has; what is the same is recognised, what differs is kept beside it |

- **An edit made from another version than the one here never replaces it**: it is kept beside it as a conflict. A file or folder is deleted
  for a program only when macOS had been told of its version and of everything in it; else it is brought back. That is looked at once
  more after it was taken out of the files, where nobody can put anything into it.
- **To a request with a content we never answer "no such item"**: macOS would delete the user's edit with its item. A file that was
  deleted meanwhile gets its content back under the same number, in its folder or the nearest one that is there; one we have forgotten
  waits. An edit outlives a deletion.
- **Links and special files are not synced and are counted**: we are told of them once and refuse them, so they are only in macOS' copy.
  While there is one, the folder is not taken away, and the user is told.
- **A list of the contents macOS has is used only when all its parts came**, on one connection and not after a newer list, and never between
  asking for everything anew and `importDidFinish`: half a list would look as if the rest had been given up.
- **Space is given back in one order**: macOS gives up its copy first, and refuses while that is open or has an edit we don't know;
  then ours goes, as on Linux. "Remove Download" in Finder, and what macOS removes when the disk is full, reach the engine as the user's wish to
  free these files. "Always keep" is macOS' own policy for the item.
- **Looking downloads nothing** (rule 10): macOS lists and searches by name without contents, the extension says there is no
  thumbnail, and names the programs for previews, the search index and backups as ones that get no content. macOS compares the names
  of their files. It does not say which program asks, so the window can't either.
- **Where the files are.** The storage folder is `~/Library/Application Support/Asya Drive/Files/<name>`, with what comes and the index
  beside it. The folder in Finder has a place and a name that macOS chooses; it is written down as the folder's path once it is shown.
  Going back, the files get the place the user chose (`goes_to` in the account file), else the folder's earlier one, or a new one in the home
  folder when that is in `Library` or taken. All of these are on the disk of the storage folder: a folder is only ever renamed.
- **A storage folder keeps its path**, because macOS knows the folder by it. One that somebody moved and that **Locate folder…** finds goes
  back there, so Finder has one folder and not two. One whose account has to be confirmed again goes in with what is in it, also what never
  synced; a new, empty one takes its place only when it is certainly gone.
- **What macOS keeps when its folder goes is noted before** (`<name>-going` beside the storage folder), until the account file has its
  answer. A run that ends in between tells the user at the next start that there may be something.
- **One at a time answers macOS and writes into a storage folder.** While an ended link or a download has not come to its end, the folder is
  not shown again and not taken away.
- **The end of a run leaves the folder**, unlike a mount. It goes when files on demand are turned off or the account is removed: only after macOS
  said that it told us everything, and in a way that keeps what was not synced. When that can't be done, the folder and the files stay.
  Removing the app without that takes the folder in Finder with it; the storage folder stays.
- **What Finder shows otherwise than elsewhere:** a file that is here but was not opened in Finder yet can have the cloud for a while; tags, the
  time of the last opening and whether a file can be run stay on this Mac.
- **Whether it works without a paid certificate is open.** Apple's API wants the program that adds a folder to be in the extension's app group;
  by what Apple's staff write in the developer forum an ad hoc signature cannot count on one since macOS 15. The trial for it is
  `macos/file-provider/trial.sh` (ROADMAP, F4). Where macOS refuses, nothing is moved, the app says why (DESIGN §20.2, §20.7) and
  every file is kept on the computer.

**The engine so far** (2026-12-30; not everything is written):

- **Without the marks nothing is synced.** While nothing can read the system's marks, a folder that has files on
  demand, or one online-only file in the base, is not touched at all and says why (`OnDemandError::NotAvailable`):
  there an online-only file looks like an empty one, which would be sent or replaced.
- **One interface for the three systems** (`crates/engine/src/system.rs`, `Placeholders`): read a mark, make an
  online-only file, hold a file, and while it is held mark it anew, empty it or remove it, and fetch through the system,
  so that programs that wait get it too. The engine decides and records, the system only does. The file is held from the
  engine's last look until the result is in the database.
- **Contents come from one place** (`supply.rs`, `Supply`), for programs and for the engine alike: at most four for
  programs at a time, which don't wait for the transfers of a plan. The hash is taken from the bytes that were written, not from
  what the drive says of them. `Supply` also answers from memory which marks the base knows (rule 17) and where every path stands.
  With no drive behind it, as while the account is signed out, programs get an error and every file stays as it is.
- **A mount of somebody else over the folder's place is left alone** (2026-12-30). `/proc/self/mountinfo` is read before anything is shown or taken
  away there. Our note or an unmount would otherwise reach into, or away, what the user put there.
- **A storage folder that is certainly gone is given up, and remembered** (2026-12-30): `lost_folders` in the account file has where it had been, as nothing
  else does. It is told after every start until its notification was pressed, 30 days at most.
- **Before the programs are removed** (§9) every folder is counted by what `leave` would take out of it, on the disk and not only in the
  database, so the number the user agrees to is the one that goes. The programs that use a file of any folder are asked for before the
  first goes out of view, as the unmount doesn't wait for them and the daemon ends right after, and once more when all are out of view: what a
  program opened until then is found by the number of the mount, as it has no path any more. All folders are out of view before the first is moved. If a later one fails all the same, those before it are merged and shown again by themselves.
- **What a program could not open is told, once** (2026-12-30, DESIGN §20.7). The mount says how each wait of a program ended, the engine's
  supply adds what the drive said, and `syncing/opening.rs` keeps it: a file once, the last thousand of an account, for an hour at most, in memory. It is
  gone when the cause is: the file opens, the network is back, anything comes from the drive, the account signs in, space was
  freed. A notification says something new at most once a minute, so that a program that opens a whole folder is told of once. A
  version that was just replaced waits 3 seconds, as the system mostly opens the file again by itself. Not told at all: a download
  somebody stopped, programs that only look (previews, search, backups), which are refused before anything is fetched, and a file whose place is
  not known, as "a file" without a name would only worry its user. Offline, throttled and failed count as over with the first
  byte from the drive, whichever file it is for.
- **A paused account still brings what programs open** (`serving.rs`, `Serving`): the user paused syncing, not their files, and one
  that then can't be opened looks broken. It is `Supply` with the drive and the base behind it, and no engine: no look at the folder, no
  plan and no journal, so nothing can move but the content a program asked for. What was fetched or cut is written into the base as
  beside an engine, so the next one finds it true. Three things follow from it. A download that is under way in the moment the user
  pauses or goes on ends with an error, and the file can be opened again. A file that changed on the drive since the pause can't
  be opened once that is known, until syncing goes on: its mark is of the version before. And the file managers' marks stay as they
  were at the last plan, but for what was opened.
- **Linux' part is in `crates/core`** (`mounted.rs`), which joins `Placeholders` and `Supply` to `crates/vfs`: the engine
  is the same on every system and needs neither FUSE nor the bus, and `crates/core` starts and stops both (below).
- **A file with several names (hard links) keeps its content**, and that is told: to empty it would empty them all.
- **A file that the drive serves with another size than it lists** (§5) can't be opened with that mark. The program gets
  an error this once, and the engine fetches the file with the size it really has.
- **A crash between the mark and the emptying** leaves a marked file with its bytes. They are cleared only when
  they are what the drive has, or what the base has as this file's synced content; anything else is told and stays.
- An online-only file that goes because it was deleted on the drive is told as that in the activity (`online_only_removed`), and never as
  something in the trash: nothing of it was here. One that goes because its folder was left out is told with that folder.
- The marks are read after every look at the folder. A marked file is never opened or hashed, and what was known of
  its content before is forgotten. A step whose file has another mark than at the look does nothing.
- **A file that changes between the scan and the look at its mark waits alone**, as one that is being written, and is
  looked at again soon. A program that never stops writing to one file keeps nothing else from syncing.
- **Space is given back only for what was read and found to be the drive's.** When the content is another one though
  size and time are the same, it is an edit: it goes to the drive, and the file stays. Where the base doesn't know what was
  synced, the file stays too, and that is told.
- What the base says is written only where it still says what the plan read, in one transaction: a program may have
  fetched the file meanwhile. A move writes only the place, for the same reason.
- The user's "Bring them back" for an online-only file is written into the journal, the only answer that is: without
  it every start would ask again. It only ever keeps a file, and goes with the question.
- "Keep this computer's version" of a conflict works when the drive's version is online only: only its mark goes, and
  into no trash. It is refused when the version that would be kept has no content here.

**How an account changes over on Linux** (2026-12-30, `crates/core`: `on_demand/`, `syncing/shelf.rs`, `syncing/files.rs`):

- **What the user wants and where the files are is kept apart** in the account file. A call only writes the wish (`when_opened`,
  `free_up`); the account's host does the work, one step after the other, each written down before it begins (`Step`: `into`,
  `there`, `back`, `leave`). So a crash at any point is finished at the next start, and a wish that is taken back in the middle needs
  no undoing of its own.
- **The folder is renamed, never copied**, into `.<name> (Asya Drive)` beside it. The rename replaces nothing (`RENAME_NOREPLACE`)
  and stays on the file system; the top folder of a disk is refused. Each function first looks where the folder is, by
  its identity, so doing it again is safe; one that has another marker by now is still the user's folder. The storage folder is closed to other users, and the permissions it had are given back.
  It is closed again before each time it is shown: one that somebody opened up would otherwise be refused at every start.
- **Marks from elsewhere are taken off** when the files go into the storage folder: an archive or a backup can bring one, and a
  file with a mark counts as one without content. The same holds on the way back: only a mark the state database knows counts, by the
  file's number and version. Without the database an empty marked file is taken for one of ours, and nothing that has a byte in it goes.
- **Files that can't be found are not given up** as long as they may only be out of reach. They are only when the folder above is there,
  on the disk they were on, without them; then a notification says where they were kept. Else it is tried again, at later starts too.
- **Turning it off never needs the mount** when everything is here: the folder goes back without being shown. Files that are only on the
  drive do need it, as only the mount keeps a program from a file that is not whole; the details then say so, and that choosing another
  folder moves back what is here. A new folder in which it is not possible keeps every file, whatever the old one did.
- **A storage folder that the user put at the folder's own place** and located there goes into a new one. The account file remembers that its
  marks are ours (`own_marks`), or its online-only files would become empty ones of the user's. In the open nothing kept a program from writing
  into one of them, and the next download would write over that: its content is copied to "<name> (incomplete)" beside it, on the disk before the file
  is emptied. When the folder becomes an ordinary one instead, the file gets that name and never goes to the trash.
- **An online-only file that was made and not written down**, as after a crash, is told by its mark: it is empty, and the drive has its item. It leaves
  with the others, also while the account is paused and no engine comes that would find it.
- **What was synced is forgotten when a folder becomes an ordinary one**, in the state database too. A second daemon with an older account file in
  memory finds nothing deleted in it then. What is always kept stays.
- **A folder with a storage folder is never taken as an ordinary one**: naming the hidden folder to `LocateSyncRoot` finds the folder beside
  it, and no setup binds it. A mount is found by its number and not its path, which changes with every folder above it.
- **Back only when everything is here.** `everything` has the engine download first; the folder goes back once nothing is online
  only, and is looked through once more before it is moved. Until then it stays as it is, and `when_opened` stops it.
- **Leaving without the contents** (the account is removed or takes another folder, the state database is lost, the drive was
  replaced): the empty online-only files are taken out, each put aside and looked at again first. A part of a file goes to the
  trash as "(incomplete)", or stays under that name. A file with a mark nobody can read stays as an ordinary file. The folder is then
  merged with the drive, so nothing that is missing counts as deleted. When something is in the folder's place, the files go
  beside it as "<name> (2)": they never stay hidden.
- **The folder is shown as long as Asya Drive runs**, also while the account is paused, signed out or offline, as what is here can be used.
  The mount belongs to the account and outlives its engine. At the end: the engine, then the mount, then what programs changed in
  memory maps is written, for at most ten seconds. A file that a program still has open is served until the daemon ends, and right before that
  the last of it is written once more: Asya Drive stands between that program and the disk, and nobody else would do it. While it can't be
  shown nothing syncs, the state says why, and it is tried again by itself. Each account has its own.
- **Whether it is possible is tried**, with a file of a moment beside the folder: the disk has to keep marks and to rename without
  replacing. A program that has a file of the folder open is a reason to ask only for a folder that is in use already
  (`ChangeFiles`), not at a setup.
- **Existing accounts stay as they are** until the user changes them.
- **A SharePoint library is a folder like an account's** (2026-12-31): its own mount, sync root or domain, in the ordinary folder of
  its organisation. Each is made and ended alone: stopping one takes its online-only files, leaves its whole ones, and touches no
  other. The file managers' marks and menus work in each, and not in the organisation's folder. A library that is read-only here
  looks no different: no system is told to refuse changes in it, as that would also lock the user's own files there, and they could
  not be moved out. What happens to a change in it is in §5.
- **Always keep, download once and free are wishes in the state database**, for the engine. Freeing is the one that is not
  kept for later: offline or paused nothing is freed, and a freeing that is cut off is taken back, as nobody expects files to go hours later.
- **A path counts by its names.** One outside the sync folders, and one of a folder above them, is refused; only the sync folder
  itself, or `/` on the drive, is everything. A call that names files of two accounts and can be taken back or followed is
  refused, as its answer has one id.
- **Before the computer sleeps the downloads for programs are stopped**: a program that waits for one can't be frozen, and the
  computer would stay awake. None begins until it is awake again.

**Order:** the planner and the database with the new state and its simulation; Linux; Windows; macOS; each with the
window's and the CLI's part.

## 8. Living on the Linux desktop (`crates/desktop`)

Everything goes through freedesktop standards, and through the portal when running in Flatpak:

| Need | Native packages | Flatpak |
| --- | --- | --- |
| Trash | freedesktop Trash spec (`$XDG_DATA_HOME/Trash`, `$topdir/.Trash-$uid` on other mounts) | Trash portal |
| Secrets | Secret Service (GNOME Keyring, KWallet, KeePassXC…) | the same, over the bus (`--talk-name=org.freedesktop.secrets`), not the Secret portal |
| Start at login | the systemd user unit `asya-drived.service`, enabled from the settings | Background portal |
| Notifications | `org.freedesktop.Notifications` | Notification portal |
| Metered network | NetworkManager | Network Monitor portal |
| Sleep | logind on the system bus: `PrepareForSleep`, and a delay inhibitor while transfers run | the same (`--system-talk-name=org.freedesktop.login1`) |
| Tray icon | StatusNotifierItem, registered under the daemon's unique bus name | the same (`--talk-name=org.kde.StatusNotifierWatcher`) |
| Light/dark | the Settings portal (`color-scheme`) | the same |
| Open a folder, show a file in its folder | the daemon: `org.freedesktop.FileManager1` (the portal refuses it, below); the window: the OpenURI portal's `OpenFile` / `OpenDirectory`, without a portal `org.freedesktop.FileManager1` | the portal only, passing an fd opened inside the sync root |

- **Trash directories on other mounts** follow the Trash spec strictly: `$topdir/.Trash` only if it
  is a real directory with the sticky bit and not a symbolic link; `$topdir/.Trash-$uid` only if
  the user owns it, its mode is 0700 and it is not a symbolic link. Otherwise trashing fails and the
  file stays (§6), so another user of a shared disk cannot collect our deleted files.
- On a metered network large transfers pause (a setting); after resume from sleep the engine asks
  for the delta and scans.
- **Secrets, the only store** (the owner's rule): refresh tokens, and the client secret of a user's own
  Google client, live in the Secret Service and nowhere else. Not the Secret portal either: it keeps an encrypted keyring file in the app's data
  folder, and "never in files" holds without exceptions.
  - **A client secret, its client id and its refresh token are one item** (2026-12-29, `SignInSecrets` in
    `crates/secrets`): the Secret Service cannot change two items at once, so with two a crash in between
    would leave a new token beside an old secret, or a secret whose account is gone. As one they are
    stored, replaced and deleted together, and an older copy that a crash leaves behind is whole. The
    item is a first line that names the form, then the provider, the client id, the secret and the token,
    a line each; without a client secret (OneDrive) it is the token alone, as before.
    - **The item says what its secrets belong to.** They come out only for the client and provider that
      the account names; an item of another one (a crash between storing a new sign-in and writing the
      account file), or of a form we don't know, is an error and nothing of it is ever sent. The user
      signs in again. **That new sign-in replaces an item of an unknown form** (2026-12-29), which a later
      Asya Drive may have made before the user went back to this one: otherwise the account would stay signed
      out for ever. The price is what the later version kept there, perhaps a client secret, which the user
      then has to enter again. Nothing else replaces it, a rotated token least of all.
    - **A rotated token never takes the client secret away.** The store takes a `SignInSecrets`, not a
      token, so the compiler refuses a bare one; and it does not put a token alone in the place of an
      item with a client (`OtherClient`), as far as it can read that item. Google shows a secret
      only once.
    - **A rotation reads, changes and stores** (`read`, `with_refresh_token`, `store_without_prompt`) in one
      go under the account's secret lock, as entering a new client secret does (`with_client_secret`).
      Changing a copy from when the session was made would bring an old secret back.
  - **The trade-off, accepted:** in Flatpak, `--talk-name=org.freedesktop.secrets` lets the app
    reach the whole unlocked keyring, not only its own items, where the Secret portal would isolate
    it. The code searches only items with our schema attribute, talks to the Secret Service over an
    encrypted (Diffie-Hellman) session, and speaks only the D-Bus API (our own client, below;
    crates such as `oo7` pick a portal-backed file inside a sandbox on their own).
  - **No Secret Service** (some tiling setups, a machine without a desktop): sign-in stops with a
    clear message naming the packages that provide one. A session without a desktop works when a
    Secret Service runs in it and is unlocked, for example GNOME Keyring unlocked by PAM at an SSH
    login, or KeePassXC. A server that syncs with nobody logged in is not supported yet: it needs
    a second store (such as `systemd-creds`), which is the owner's decision (ROADMAP).
  - **Locked keyring** (the daemon started before the user unlocked it): the daemon waits for the
    collection's `Locked` property to change and then continues; it never asks the user to sign in
    again because of it. "Locked" covers what each service shows of it (decided 2026-12-15, after
    review): GNOME Keyring lists a locked keyring's items as locked, and of a keyring it loaded
    from disk locked it shows only hashed attributes and a generic schema; KeePassXC shows nothing
    of a locked database; the spec and KWallet allow single items to be locked. So a search that
    finds nothing unlocked while the default collection is locked, or while an item that may be
    ours is locked, answers `Locked`, never "no token" (which would send the user to sign in
    again). A locked item counts as possibly ours unless its `application` or `account` attribute
    is readable and different. Only the default collection is checked, not every collection:
    asking to unlock keyrings Asya Drive never wrote to would prompt the user for nothing.
    `unlock` targets the default collection and those locked items, `wait_until_unlocked` waits
    for both, and both look again every 30 seconds for services that announce nothing.
  - **No keyring at all** (GNOME Keyring before its first login keyring, KWallet without a
    wallet): `unlock` asks the service to create the default one (`CreateCollection` with the
    `default` alias), as libsecret does, which shows the service's own window. Only when the
    service has no collection besides the session's in-memory one (`ReadAlias("session")`):
    a service with keyrings but none set as default (a user who removed the alias, KeePassXC
    sharing databases without a default) is `NoDefaultKeyring`, and Asya Drive does not create a
    second database next to the user's; the window asks them to choose a default in their
    password manager. A KeePassXC that exposes no database at all looks the same as an empty
    GNOME Keyring over D-Bus; it gets the creation request, and KeePassXC answers it with its own
    dialog.
  - **The client** (`crates/secrets`, decided 2026-12-15 with M1): our own client of the Secret
    Service D-Bus API on the workspace's zbus 6 and the RustCrypto primitives, not a crate.
    `oo7` 0.7 needs Rust 1.95 (we build with 1.89) and always brings its portal-backed file
    keyring, which the rule above forbids; `secret-service` 6 panics in library code when the
    random number generator fails, keeps the session key and decrypted secrets in ordinary memory,
    uses a big-number library that is not constant-time for the key exchange, and cannot stop
    waiting for a prompt. The protocol is small, and the tests prove our client against a real
    GNOME Keyring (below).
  - **Encrypted sessions only:** `dh-ietf1024-sha256-aes128-cbc-pkcs7` (the spec's one
    algorithm, offered by GNOME Keyring, KWallet's `ksecretd`, KeePassXC and oo7): Diffie-Hellman
    over the 1024-bit MODP group of RFC 2409 with a constant-time exponentiation, HKDF-SHA256 to an
    AES-128 key, a fresh random IV per secret. A service that offers only `plain` is refused
    (`EncryptionUnsupported`), never used: the session bus is shared with every program of the
    user, and some bus monitors record message bodies. A session is opened for each operation and
    closed after it; the key, the shared value and every plaintext are zeroised.
  - **Items:** in the default collection (`ReadAlias("default")`), labelled for people
    ("Asya Drive: OneDrive sign-in for {email}", DESIGN §9.4) and found by the attributes
    `xdg:schema` = `io.github.dogusp.AsyaDrive.RefreshToken`, `application` = `asya-drive`, `account`
    = the account key; the token is only ever the secret, never an attribute. Every found item's
    attributes are checked again (another program's item is never read, replaced or deleted), and
    deleting needs only the account key, so a sign-out postponed while the store was unreachable
    ("Remove anyway", DESIGN §9.4) is carried out later without the token; the queue for that is
    the daemon's. After storing, the item is read back in the same session and compared (in
    constant time) with the token; one that does not hold it is deleted and the call fails. An
    item another program deletes between our search and our next call is treated as gone
    (`NoSuchObject`, `UnknownObject`, `UnknownInterface` or `UnknownMethod`): skipped when
    reading, counted as deleted when deleting. Of several copies (a crash between two stores)
    the newest by `Modified` is read, equal times going by the item's number, and a store
    removes the others.
  - **What the daemon must do with the store:** store and delete for one account one after the
    other, never at once, and drop a store still pending (a refresh that rotated the token) for
    an account being signed out. After every token it loads and every refresh, compare the
    identity the provider reports (tenant id, user's object id, drive id; §5) with the one
    recorded for the account: on a mismatch it refuses the token, syncs nothing and asks the
    user to sign in again (see "Who else can reach the tokens" below).
  - **What each error becomes** (`SecretStore` errors to the daemon's results; DESIGN §5.2,
    §7.3, §9.4, §9.7; updated 2026-12-15 with M1). Signing in: `Locked` is the
    `waiting_for_keyring` step and an unlock, then `keyring_still_locked` if it stays locked;
    `NoKeyring` is the `creating_keyring` step when the store has no keyring at all
    (`no_keyring_open` when the user closes its window) and `no_default_keyring` when it has
    keyrings but no default; `Dismissed` is `keyring_still_locked`; `Cancelled` is `aborted`;
    every other error is `no_secret_store` with a reason: `not_running` (`NoService`),
    `no_encryption` (`EncryptionUnsupported`) or `not_answering` (the rest, the cause in the
    details). `SignOut(refuse)` answers `ok` (also when the open default
    keyring holds no sign-in for the account, or a prompt left open may save one later: it is then
    queued, §4), `keyring_still_locked` (also when the store shows
    no keyring and the user does not open or create one), `no_secret_store{reason}` (`not_running`
    or `not_answering`: a deletion opens no encrypted session, so `no_encryption` never comes),
    `no_default_keyring` (the store has keyrings but no default), `cancelled`, or `failed` with
    details when the account file cannot be written (the account stays as it was);
    `SignOut(defer)` queues the deletion for every store error, and is `failed` when the queue is
    full (§4). An account's task makes the same
    errors its state (`keyring_locked`, `no_default_keyring`, `secret_store_missing{reason}`);
    `PromptNeeded`, which only the calls that never prompt return, is `keyring_locked` until the
    user deals with the store; a store that answers but holds no sign-in is
    `signed_out{missing}`. The full table is in `crates/secrets/src/error.rs`.
  - **Who else can reach the tokens** (recorded 2026-12-15, after review): the Secret Service
    has no access control between programs of the same user. Any program in the session can
    read our items from an unlocked keyring, plant an item with our attributes, or, where no
    Secret Service runs, claim `org.freedesktop.secrets` itself and receive the token when we
    store it. This is the standard's trust model (the user's session is one security domain)
    and no client can change it; Asya Drive does not pretend otherwise. What it does: secrets
    travel only encrypted, the store never sends a secret to a name it did not just open a
    session with, and the daemon checks the identity behind every token it loads (above), so
    a planted token cannot make it sync another account into the user's folders.
  - **Prompts:** reading never prompts; a locked keyring is reported (`Locked`) and the daemon
    either asks the service to unlock it (`Unlock`, the service shows its own dialog; one prompt at
    a time, DESIGN §4.5) or waits until something else unlocks it. Only what the user started
    asks: a sign-in, a sign-out, **Unlock**; work the user did not start (storing a rotated
    sign-in, the deletion queue) uses the calls that never prompt (`store_without_prompt`,
    `delete_without_prompt`: a prompt the service asks for is handed back unshown,
    `PromptNeeded`) and waits for the user (§4, "Background work never prompts"). A service that answers
    `Unlock` with no prompt while things stay locked (it unlocks in a window of its own) is
    waited for like any other unlock; `Dismissed` means only that the service said the prompt
    was dismissed, and a prompt that ends without that while something is still locked is
    `Locked`. A prompt the service showed is never dismissed (`Prompt.Dismiss`), not even when
    the wait is cancelled: GNOME Keyring before 51 aborts
    when an unlock prompt is dismissed ("Fix crash when prompt is dismissed [!110, #37]" in
    its 51.0 NEWS; Debian 13 ships 48.0, Fedora 45 51.1), which would take down the user's whole
    keyring, and the service's version is not visible over D-Bus (inside Flatpak not even which
    service it is). The dialog stays for the user to answer or close, and what they answer still
    applies; with GNOME Keyring a second request queues behind it (tested), other services may
    show a second dialog. What a left prompt may still save is remembered (§4, "Prompts left
    open"). `Prompt.Dismiss` is sent in one case only, checked on 2026-12-22: to
    hand back a prompt that was never shown, when `CreateItem` or `Item.Delete` answers a call
    that may not prompt with one, the deletions that tidy up after a store included; otherwise the service would keep the prompt and the change
    waiting in it. GNOME Keyring never gets that message from us: it answers those two calls at
    once or with `IsLocked`, never with a prompt, by its source and by a test run against 48.0 (in
    a Debian 13 container) and 51.1 in every state Asya Drive meets (unlocked, locked, no keyring,
    a dialog open). As a further check, a `Dismiss` sent by hand to unshown prompts of 48.0
    left it running.
  - **Cancelling and time limits:** every operation that can wait for the user takes a cancel
    future, which the daemon always passes (the user's Cancel, shutdown); it stops the whole
    operation wherever it is, releases the one-prompt lock and closes the session, also when the
    operation's future is just dropped. Every single call to the service or the bus is limited
    to 25 seconds (`TimedOut`), so a service that hangs cannot hold the daemon; waits for the
    user have no limit but the cancel. Our own bus connection closing (`BusClosed`) is told
    from the service quitting or being replaced (`ServiceVanished`).
  - **Tests** run a real GNOME Keyring (`gnome-keyring-daemon --components=secrets`) on a private
    bus with a throw-away home folder, and a fake gcr system prompter in place of the desktop's
    password dialog (`crates/test-bus`, `keyring`); they never reach the user's bus or keyrings.
    Both CI jobs install `gnome-keyring`; without it the tests fail and name the package. They
    ran against GNOME Keyring 48.0 (Debian 13, in a container) and 51.1 (Fedora 45). What GNOME
    Keyring cannot be made to show (KeePassXC's hidden locked database, items locked one by one,
    unlocking without a prompt, prompts to create or delete an item, items deleted by another
    program between two calls, a service without encrypted sessions, invalid public keys,
    replies of the wrong shape, calls never answered) runs against a programmable fake Secret
    Service on the private bus (`crates/secrets/tests/support`), whose key exchange is written
    again from the spec rather than borrowed from the client.
- **The portal refuses the daemon outside Flatpak** (found 2026-12-31), so the daemon doesn't ask it there: a page goes to `xdg-open`, a folder to
  `org.freedesktop.FileManager1`, at once and without an attempt that fails first (`portal_refuses_us` in `crates/desktop/src/linux/mod.rs`).
  - **The cause.** To tell what kind of program calls, the portal opens `/proc/<pid>/root` and looks for `.flatpak-info` in it. When it can't open
    that, it refuses every call ("Portal operation not allowed: Unable to open /proc/…/root"), as the caller might be a sandboxed app that ended
    (`open_flatpak_info` in `src/xdp-app-info-flatpak.c` of xdg-desktop-portal 1.22.2; the same in 1.14.4, 1.16.0, 1.18.4 and 1.20.3).
    The kernel lets only somebody who may trace a process follow that link (proc(5), ptrace(2)), and `PR_SET_DUMPABLE` 0 ends that for the
    user's other programs. The unit's hardening has no part in it. Seen on Fedora 45: the link of the running daemon can't be read by its own user.
  - **Why it stays so.** The same attribute guards `/proc/<pid>/mem` and `ptrace`, so a daemon the portal could look at is one whose tokens
    any program of the user could read (§12). The attribute is for all of `/proc/<pid>` or nothing. The portal does remember a caller, so a
    call before the protection is taken would help, but only until the portal is started again, and it would leave the daemon open while it starts.
    The registry for programs outside a sandbox (`org.freedesktop.host.portal.Registry`) makes the same check first.
  - **Nothing is lost:** both ways are freedesktop standards, start the program outside the daemon's unit and pass the focus on. In the Flatpak
    the portal sees the sandbox's proxy, not the daemon, and is asked as before. The window keeps no tokens and asks the portal.
- **The sign-in browser** (`crates/desktop`, `Browser`, decided 2026-12-15 with M1): the daemon
  opens the sign-in address in Flatpak through the OpenURI portal (`OpenURI` with `ask` false and a
  `handle_token`, waiting for the request's `Response`), which lets the desktop pick the browser and
  focus it. Outside it, where the portal refuses the daemon (above), and for a program the portal serves
  where none answers (window-manager
  sessions without `xdg-desktop-portal`, a portal without an OpenURI backend, a portal error), it
  runs `xdg-open`, the freedesktop way of opening a URL, as a transient systemd user unit of its
  own (`app-io.github.dogusp.AsyaDrive-xdg\x2dopen@<random>.service` in `app.slice`, `Type=exec`,
  `ExitType=cgroup`): outside the daemon's sandbox and alive after the daemon exits, as the
  browser must be. Without a systemd user manager (the daemon run by hand) it is a child in its
  own process group. A user who closes the portal's chooser (`Response` 1) has answered, so
  nothing else is tried; neither after a portal that took the request and did not answer in a
  minute, nor after one that quit holding it (`NoReply`): a second browser would only surprise.
  A portal call that does not return within 20 seconds never reached a chooser, so the fallback
  runs. Inside Flatpak there is no fallback: `xdg-open` there is a front for the same portal.
  Every way it can fail is one typed result (`NotOpened`), which the window turns into
  "Asya Drive couldn't open a browser" with the address to copy (DESIGN §7.3). Decided after
  review (2026-12-15):
  - **Only the authorize endpoint:** `https://login.microsoftonline.com/{tenant}/oauth2/v2.0/authorize`
    with `common`, `organizations`, `consumers` or a GUID as the tenant, and only the characters
    RFC 3986 allows in a path and query (percent escapes well formed), never `$`. Logs never show
    the query.
  - **The response is the portal's:** the subscription to `Request.Response` is made before the
    call and is not tied to a path (a portal older than `handle_token` picks its own and may
    respond before its reply is read); a response counts only when it comes from the portal's
    unique name that answered the call and on the request path it returned, so another program
    cannot end the sign-in with a fake "closed".
  - **The unit:** the command line goes as `ExecStartEx` with the `no-env-expand` flag, so
    systemd passes every argument as it is (checked on systemd 262: `ExecStart` set over D-Bus
    expands `${NAME}`, a word that is `$NAME`, and `$$`; specifiers like `%h` are not expanded
    in either). A manager without `ExecStartEx` (systemd before 243, older than any distribution
    we support) refuses the property, and then `ExecStart` is used, which is safe because the
    address can hold no `$`. The daemon's `DISPLAY` and `WAYLAND_DISPLAY` go with it as
    `Environment=` (some sessions do not import them into the user manager; the manager sets
    `XDG_RUNTIME_DIR` itself). `AddRef` keeps the unit and its exit status until the daemon has
    read it and calls `Unref`; `CollectMode=inactive-or-failed` then removes it, failed or not,
    so nothing is left in `systemctl --user --failed`. Ran on systemd 262 in a container:
    success, exit 3, a program that cannot execute (203) and one still running after the grace
    all reported, no unit left after any of them.
  - **Tested** against fake portals and a fake systemd manager on a private bus (the fake
    expands `ExecStart` as systemd does, so a regression shows), and with the real
    `xdg-desktop-portal` 1.22.1 under GNOME Shell and under KWin in throw-away containers.
- **The tray icon** is a StatusNotifierItem from the daemon. KDE Plasma, Xfce, Cinnamon, most
  window-manager bars and Ubuntu's GNOME show it; stock GNOME does not. So the tray is a shortcut,
  never the only way in: the window, opened from the application menu or by starting the app again,
  shows everything, and notifications speak only when something needs the user.
- **The background services** (`crates/desktop`, decided 2026-12-22 with M6). Rules they share:
  - **A missing service is a state, not a failure** (`Unavailable`: missing, not answering, refused,
    nonsense, bus closed). Each service is followed by the owner of its name, so one that comes late
    or starts again is used without restarting Asya Drive. A missing service is waited for, not
    polled. One that is there and fails is asked again, after 5 seconds doubling to 5 minutes, also
    when it says that it lacks the object or the method: it may still be starting. The one
    exception is the network portal in the Flatpak, which the bus starts when it is called: it is
    asked again on the same schedule while it is missing.
  - **Every call ends** (10 or 20 seconds), and every signal is checked for its sender: it counts
    only from the present owner of the name, since any program may send a signal straight to us.
    Signals are read by tasks that never wait and drop what does not fit, because zbus stops the
    whole connection for one full queue. Dropping a service's handle ends it.
  - **Notifications**: one task speaks to the server, so replacing and withdrawing keep their order.
    The numbers of a server that quit are thrown away (they could name another program's
    notification) and nothing is shown again by itself: the user may have closed it. The portal
    keeps our own keys, so those stay valid. At most 64 are kept on the screen; the oldest goes.
    The daemon withdraws all before it quits, because nothing would answer their buttons.
  - **The tray has a bus connection of its own**: the standard has no way to take an icon back but
    to leave the bus, and this lets the setting turn it off while the daemon runs. Menu numbers are
    never used twice, so a click that crosses a change does what the user saw, or nothing. The
    standard has no bold text, so the menu's header is two lines that cannot be pressed. At most 20
    folders are listed, then "More folders in Asya Drive…". Changes are announced at most four times
    a second. The icon is never `Passive`, which trays hide.
  - **Tray icons** are symbolic SVGs (`crates/desktop/icons`), named after the application id so
    that Flatpak exports them; the packages install them in `hicolor/symbolic/apps`. The desktop
    colours them to match its panel. The same shapes go along as grey pixels for a tray that does
    not find the names.
  - **Metered network**: `NetworkManager`'s guess that a network is metered (a phone's hotspot)
    counts. A system without `NetworkManager` is "unknown": Asya Drive tries its transfers.
  - **Sleep**: logind in the Flatpak too, not the Inhibit portal, which can only keep the computer
    awake, and Asya Drive never does that. The inhibitor is of the kind that delays, held only while
    the engine holds a `SleepHold`; the daemon has 4 seconds to pause its transfers (logind's own
    limit is 5 by default).
  - **Start at login**: `EnableUnitFiles` and `DisableUnitFiles` on `asya-drived.service`, read back
    afterwards, never forced; a masked unit and one enabled for all users are told apart. The
    running daemon is not touched. A unit enabled only until the next start of the computer
    (`enabled-runtime`) counts as off. The Background portal tells no state, so the daemon stores
    what it last granted. **The portal cannot take back its question**: `Close` waits for the same
    lock as the open dialog (xdg-desktop-portal 1.22), so the user's "Allow" counts however late it
    comes. After 5 minutes the setting says that nobody answered, and Asya Drive keeps listening until
    the answer comes or the portal quits (`Autostart::granted`). When the user took away the
    permission to run in the background, the portal refuses to turn it off as well and leaves its
    entry, so the stored state stays on and the setting says so. A system without a systemd
    user manager has no start at login yet.
  - **Folders and files**: only folders are opened; a file is shown in its folder, never opened,
    because opening could run it. The portal refuses a descriptor of `O_PATH` with `O_NOFOLLOW`
    and, from the Flatpak, any that could write, so what the engine opened is opened again for
    reading only, through the descriptor, and compared by device and inode. For a link, a pipe, a
    device or an unreadable file, the folder it is in is opened.
  - **No battery saver**: DESIGN asks for none.
  - **Wired** into the daemon by `crates/core/src/life/` (2026-12-29, §4). A portal that quits with a
    question of ours ends the wait for it, as its successor knows nothing of it; and a service that starts
    anew is asked at once, without the waits its predecessor had earned.
  - **Tests** run fakes of every service on private buses (`crates/desktop/tests`): restarts, late
    and missing services, silence, wrong types, strangers' signals, floods.

### Windows and macOS: what takes the place of Linux's own means

Decided 2026-12-29 from Microsoft's and Apple's references and Asya Mail's experience; **most of it is
not written yet**: ROADMAP W1 to W5 names the parts. What a reference leaves open is marked "to be tried": it is settled by a
test on the system itself before the code that needs it, never by assumption.

**How the code is divided.** The rules stay where they are, once. Where a crate asks the system, it does so
through one small module with one file for each system (`sys/{linux,windows,macos}.rs`), chosen at compile
time; no `cfg` anywhere else. What several crates need of Windows, and names and reads at a position on every
system, is in `crates/portable`. There is no crate for "the system" as a whole, since what `crates/local` asks has
nothing to do with what `crates/desktop` asks. `unsafe` stays inside those files, each block with its reason.

| | Linux | Windows | macOS |
| --- | --- | --- | --- |
| Window and CLI to the daemon | D-Bus session bus | the same interface over a named pipe | the same interface over a socket |
| Who the daemon is | systemd's unit | owner of the pipe, then the program of its process | the peer's user, then its program |
| Refresh tokens | Secret Service | Credential Manager | login keychain |
| Watching | inotify | `ReadDirectoryChangesW` | FSEvents |
| Trash | freedesktop trash | Recycle Bin (`IFileOperation`) | Trash (`trashItemAtURL`) |
| Start at login | systemd user unit, portal | the user's `Run` key | a file in `~/Library/LaunchAgents` |
| Again after a crash | systemd (`Restart=on-failure`) | a process of our own | a process of our own |
| Network, metered or not | NetworkManager, portal | the connectivity hint | `nw_path_monitor` |
| Sleep | logind | suspend and resume notification | `IORegisterForSystemPower` |
| Tray | StatusNotifierItem | notification area | menu bar |
| Notifications | `org.freedesktop.Notifications`, portal | toasts | `UNUserNotificationCenter` |
| Title bar (DESIGN §4.6) | our own | our own bar, Windows' three buttons | our own bar, the Mac's three buttons |
| Folders of our own | XDG | `%LOCALAPPDATA%` | `~/Library` |

**The user's files.** The rules of §6 hold on every system: expect, look, act, look again; nothing is
concluded from an absence that is not proven.

- **Replacing a file is the great difference.** Linux exchanges two names in one step, and so does macOS
  (`renameatx_np`, `RENAME_SWAP`). Windows cannot. `ReplaceFileW` is not used: it is several steps under one
  name, may fail between them with the old file under another name, and writes the old file's attributes into
  the new one before it is certain (its errors 1175 to 1177). So on Windows we take the steps ourselves, each
  recorded before it is taken: the old file is renamed to a name of ours, replacing nothing; then the new one
  gets the name, replacing nothing. **Between the two the name is empty.** After a crash there the record says
  so, and until it is closed that path is never told as absent, never deleted at the provider, and the first
  thing the next start does is finish the step or put the old file back. If the user has put another file
  there meanwhile, theirs stays, the old one is told as replaced by it, and our download, which nobody has
  seen, goes.
- **Renaming without replacing**: `RENAME_EXCL` on macOS; on Windows `SetFileInformationByHandle` with
  `FileRenameInfo` and no `ReplaceIfExists`, through the handle that was looked at, so that nothing can take
  the file's place in between.
- **Staying below the root**: on both, one name at a time from the folder before it, following no link. On
  Windows that is `NtCreateFile` with a root handle and `FILE_OPEN_REPARSE_POINT`; junctions, mount points and
  symbolic links are reported and not entered. OneDrive's own placeholders are reparse points too: a file that
  is not on the disk is never read, for that would download it, and a folder of Microsoft's client is refused
  as a root. macOS has flags for whole paths (`O_NOFOLLOW_ANY`, `O_RESOLVE_BENEATH`); from which version is to
  be tried, and the walk works without them.
- **Identity**: on Windows the volume's serial number and the 128-bit file id (`FILE_ID_INFO`); on macOS the
  volume's UUID, the inode and the birth time. Windows' birth times say nothing (a new file gets the one of the
  file that had its name a moment ago), and are not needed: NTFS counts in the id how often its place was used, so
  no other file ever has it. In place of a birth time every item has the same constant, for the planner takes one
  with none as a number that may be another file's by now, and would never see a move.
- **Where a root may be**: NTFS on a fixed disk, and APFS. FAT, exFAT, network drives and, at first, ReFS and
  HFS+ are refused. The forbidden places are each system's own: `AppData`, `ProgramData`, `Program Files`,
  `Windows`; `~/Library`, `/Applications`, `/System`, `/Volumes` itself; and hidden
  folders of home on both.
- **A file in use**: Windows says it better than Linux. Opened without sharing for writing, a file that a
  program writes to refuses us (`InUse`), and while we hold it no program can begin. macOS has nothing of the
  kind for other programs' files: there the file is compared again after the exchange, and what a program
  saves late is kept in the Trash or as a copy, as on Linux where no lease can be had.
- **On the disk for certain**: `FlushFileBuffers` on Windows, `F_FULLFSYNC` on macOS, whose `fsync` alone
  does not make the drive write. Windows documents no flush of a folder; what a power cut leaves of a rename is
  to be tried in the virtual machine, as `tools/local-tests` does on Linux, and the records must stand it.
- **The bins may delete instead.** Windows deletes for good what is too large for the bin, or where the bin is
  switched off; that is refused before it happens, and the file stays, reported. Both bins take a path and not
  a handle, so the item is compared again in the bin, by its identity, and put back when it is not the one.
- **Names**: Windows refuses `< > : " / \ | ? *`, control characters, a dot or a space at the end, and device
  names (`CON`, `NUL`…). A file of the drive with such a name is reported and left where it is; it is never
  renamed. Both systems take upper and lower case for one name by default, and APFS takes composed and
  decomposed letters for one: two files of the drive that would be one here are reported, and neither
  overwrites the other. The open root says what its disk takes for one name (`SyncRoot::same_name_key`; a Mac's disk
  is asked, for it can be made to tell upper and lower case apart), and the planner gets that key beside the
  drive's own (`NameRules::here_key`), so it never plans two such names into one folder. An item's place counts as
  taken also when what is there has another spelling of its name (2026-12-30): without that the planner took the item
  for deleted, the executor found something at its place, and the two never came to rest. The single
  folders in which Windows can be told to mind case count as the rest of the disk: a name taken for one with
  another there is reported or gets a conflict name, and nothing is overwritten. Paths are opened in the long
  form (`\\?\`). A Windows name that is no valid UTF-16 is reported. In the database a name stays what it is
  now, bytes in UTF-8. A path below the root has `/` between its names on every system, in the databases, the
  messages and the window; and it is only ever put together from checked names, for Windows would read `x:y` as
  a file on another disk.
- **Permissions**: a new file gets what its folder hands down. A replacement keeps the old one's access list,
  named streams (Windows) or extended attributes (macOS). What comes from a drive is marked as from the
  internet (`Zone.Identifier`, `com.apple.quarantine`), so that the system warns before a program is run.
- **Watching** (`crates/watch/src/stream`, 2026-12-30): one handle on the root for the whole tree on Windows;
  when its buffer overflows everything in it is lost, and the answer says so: a full scan. FSEvents tells
  folders, sometimes only "look again below here". Both only say where to look, as inotify does here, and the
  disk is asked what is there. Neither says when a file is closed: what was changed within the last ten
  seconds counts as perhaps still being written. Windows says nothing when the root gets another name, so it is
  looked at once a minute, and before every report; a name in the short form (`LONGNA~1`) makes its folder the
  place to look at. That Windows' handle does not keep the user from renaming the root or removing the disk is
  to be tried.

**The user's files on a Mac** (`crates/local/src/macos`, 2026-12-30). The rules are the same code as on Linux; what
the system is asked is in `src/linux` and `src/macos`, and what both do alike in `src/unix.rs`. What was decided
while it was written:

- **The time a file was made belongs to its identity, and macOS moves it.** Whoever gives a file a modification time
  before that moves the other one back too. We say both in one call, so a download keeps its identity. A program of
  the user's that does it (unpacking an archive over a file) makes the file look like another one in its place, which
  is what it is taken for: no deletion follows from it.
- **Which disk:** the volume's UUID, for the number of a mounted disk is another after a restart.
- **A name that differs only in case** (or in the way `é` is written) is taken, by the item itself. Only when both
  names are shown to be one entry of one folder, and the file has no second name, is it given the other spelling by
  a rename that could replace something: there is nothing else it could be.
- **Names** are measured in units of UTF-16, 255 of them, and a path has at most 1,023 bytes.
- **What is not on the disk** (`SF_DATALESS`: iCloud and other clouds' programs) counts as something special: never
  read, for that would fetch it, never entered, and nothing is ever concluded from it.
- **Access lists** are macOS' own kind. One that lets somebody else write refuses a root, as on Linux; `admin` and
  `wheel` count as `root`, since who is in them can become it. A download has no list while it is written, whatever
  its folder hands down. On a disk whose owners macOS ignores (a usual setting for external ones) every user of the
  Mac can write; that is the user's choice and not told.
- **The Trash:** `trashItemAtURL`, so that "Put Back" works. It takes a path, so the item is held open, compared
  before and after, and put back when it was not the one. The Trash is closed to programs without access to the whole
  disk; then the item is asked through what is open, and a folder, which was read whole right before, is not read once
  more in it. An old version would lie there under our own hidden name, so it is called `name (older version)` first.
- **Memory maps:** a write through one moves no time, and neither do `fsync` and `F_FULLFSYNC`, nor the system by
  itself within a minute and a half. `msync` moves both times, also through a map of ours, and `munmap` moves `ctime`
  (measured on macOS 15 and 26, 2026-12-30). So a file is written to the disk with `msync` before it is read and again
  after it, and compared only then. While a program keeps its map and does not call `msync`, nobody is told of its
  edit; when the map goes, the file is read again.
- **Late writers:** nothing says whether a program has a file open. What it saves after a replacement is in the Trash.
- **To be tried by hand** on a Mac with its usual settings: the Trash without access to the whole disk, "Put Back",
  the question macOS asks before a program reads `Documents` or `Desktop`, and a folder in iCloud. CI's machines ask
  nothing.

**The user's files on Windows** (`crates/local/src/windows`, 2026-12-30). What was decided while it was written:

- **The creation time is no part of an identity.** Windows gives a new file the creation time of the one that had its
  name some seconds before, and any program can set it. NTFS' file number has a part that counts how often its place
  was used, so it says by itself that a file is another one.
- **A replacement in three steps:** the old file is renamed to the temporary name with `.old`, the new one gets the
  name, the old one the temporary name; none replaces anything. The tests stop at each of them, by a crash, a failure
  and another program's edit. A scan takes a file with `.old` for the temporary one,
  so its record leads to it, and nothing removes or resumes that download while it is there.
- **The marker** in the root is the exception: it is ours, a root without one stops, and so the new one replaces it
  in one step, after it was seen to be ours.
- **A file that a program writes to is `InUse`**, also only to be read: NTFS may move its times when it is closed, so
  what is read could change without a sign. The same is said when something in a folder is open that is to be
  renamed, which Windows refuses.
- **Temporary files are hidden**, for a dot hides nothing here, and only the user has permissions on them until they
  get their name. What a new file gets there is asked of Windows with an empty one, made and removed.
- **The mark "from the internet" only on what Windows runs** (`.exe`, `.msi`, `.lnk`, `.ps1`…). It would open each of the
  user's own documents locked against changes. The old version's mark is not taken over.
- **Who can write to a root:** `Users` and `Authenticated Users` are accepted where the folder has that from above,
  for Windows sets up every disk but the system's so. What was allowed on the folder itself, or to anybody else,
  refuses it.
- **The PowerShell profile's folder is not forbidden**: it lies in `Documents`, which people want to sync.
  `OneDrive`'s own folders are refused as already synced.
- **Permissions count, whoever starts the program:** nothing is opened with the right to make backups, which an
  administrator's program may have turned on and which passes over every list.
- **A second name of the same file** is refused as taken; Windows would call the rename done.
- **An old version on its way to the bin** (macOS too) gets a name with a note first, for the bin shows no other. After a
  crash there it is found by that name and its identity, and gets its temporary name again.
- **The Recycle Bin:** `IFileOperation`, which says before each item whether the bin takes it; when it would delete it
  for good we stop it, and the item stays. It knows no paths in the long form: what has one of 260 units or more, or a
  name that Windows would read as another, is refused the same way. It takes no `/` between names either.
- **A folder on its way to the bin** (2026-12-31): out of the folder kept in sync, files Windows was told of (files on
  demand) are ordinary ones again, and that changes their `ctime`. So after the move the files in a folder are compared
  as a single file is, by identity, size and time of change; before it, by everything. Elsewhere a move changes nothing
  in the folder, and both looks compare everything.
- **To be tried on a real Windows:** whether a file that is changed through a memory map counts as written to, what a
  folder's flush does, and what a power cut leaves of the three steps.

**Opening things** (`crates/desktop`, 2026-12-30): Windows' shell opens the sign-in page and shows folders in the
Explorer, on a thread of its own with a time limit, as an extension of the shell may hang; a folder is given to it
as the item it found and with the verb for folders, never as text, for it would try `name.exe` too. On a Mac
`/usr/bin/open` does both, and a folder that macOS takes for one thing (an app) is shown, never opened. Both want
a path: the open file is asked where it is, and what is there is compared with it.

**Network and sleep** (`crates/desktop`, 2026-12-30): both systems call us on a thread of their own, and no window is
needed for it. Windows' hint tells the level and the cost, and roaming or a data limit counts as metered; it is there
from Windows 10, version 2004, which is therefore the oldest Windows that Asya Drive runs on. On a Mac a phone's
network, a hotspot, and one in Low Data Mode count as metered; a login page is not told apart there. Before it sleeps
Windows waits about two seconds and a Mac up to thirty; we take two and four at most, only while transfers run, and
the engines get three quarters of that. Nothing ever keeps the computer awake.

**Starting at login** (`crates/desktop`, 2026-12-30): an entry in the user's `Run` key on Windows, a launch agent's file
on a Mac. The plan was `SMAppService`; it starts a second daemon the moment it is turned on and ends the running one
when it is turned off, so turning a setting off would stop the sync. The file only says what happens at the next login.
Both systems let the user switch it off in their own settings and keep the entry: that is read, never undone, and
turning it on here then says that the system does not allow it (Windows does not describe where the Task Manager keeps
this; what is read there is only believed when it says "off"). An entry for a program that has moved gets its new place.
On a Mac a daemon below `/Volumes`, as on the disk image, or in macOS' passing place for an app that was only downloaded
(`AppTranslocation`) isn't there at the next login: it counts as not installed, writes its path nowhere, and leaves the
entry of an installed one alone. So an Asya Drive kept on another disk doesn't start at login either. The first account
turns start at login on once Asya Drive is installed.

**After a crash** (`daemon/src/watch.rs`, 2026-12-31). On Linux systemd starts the daemon again. On Windows and a Mac `asya-drived` does it
itself: what a login or a client starts is a small process that opens nothing of the user's, starts the daemon proper as its child
(`--watched`, which only Asya Drive uses) and waits for its end. So it doesn't matter who started the daemon, or whether it starts at login.

- **Again** after a failure, a signal or an end by force. **Not** after status 0 (Quit, the end of the session, an installer that asks), 2, 3
  and 4, as in the systemd unit. It ends with the daemon and with its status.
- **The bound is the unit's:** waits of 5, 11, 24 and 54 seconds, then 2 minutes, and at most 5 starts in 10 minutes. Then it gives up, and an
  open window says "Asya Drive stopped", as in the waits. After 10 good minutes the waits begin anew. A program that is gone is not waited for.
- **One daemon for each user,** as before: a second one finds the place taken and ends with 3, and what watched over it ends too. That is so also
  when **Start again** was faster than the wait. As with systemd, `quit` during a wait finds no daemon to stop, and it comes back.
- **What a client sees** when the daemon fails at once is its own limit for starting (the window's: 30 seconds), in which it is tried again, no longer
  the first failure.
- **Installers:** the process runs the same file as the daemon, so the Windows installer sees both, also during a wait, asks the daemon to quit and
  ends by force what is left. Nothing is registered anywhere, so nothing is left behind. On a Mac launchd ends the process at logout, which passes
  that on and waits.
- **When it is ended itself,** the daemon goes on, and nobody starts it again until the next start. On a Mac, where launchd started it at login,
  launchd ends the daemon with it (`AbandonProcessGroup` is not set).
- **Why not the systems' own ways.** launchd's `KeepAlive` with `SuccessfulExit` (launchd.plist(5)) holds only for a job that launchd runs, which the
  daemon a window starts isn't. It has a pause that never grows (`ThrottleInterval`) and no bound, and makes no exception for some statuses.
  Windows' `RegisterApplicationRestart` is about unhandled exceptions and programs that hang, not an error status or an end by force, only offers
  the user a restart, and does nothing in the first 60 seconds (Microsoft's reference); the reports of crashes it hangs on are off here (§12). A
  task of the Task Scheduler (`RestartOnFailure`) has one fixed interval, starts again only what it started, and stays when the app goes.

**Notifications** (`crates/desktop`, 2026-12-30): toasts on Windows, `UNUserNotificationCenter` on a Mac. What both have
in common is in one place (`board.rs`): the order, what replaces what, at most 64, and that only one that is still on
the screen, and only a button it has, is answered. Of an error only the number is kept, as its text could hold what
was to be shown. Those that an earlier daemon left are removed at the start, as nobody hears their answers. Windows
shows toasts only for a program whose name and icon are in the registry under its id, which the installer writes
(W5); macOS only for a program in a bundle, and it asks the user once, with the first notification. **To be tried**
with the packages: that a click in Windows' notification centre reaches the daemon after the banner is gone, and that
macOS tells a daemon without a window of a click.

**The tray on Windows** (`crates/desktop`, 2026-12-30): an icon in the notification area, from a window that is never
shown and a thread of its own. What the menu holds and what its numbers mean is the same code as on Linux, and
Windows draws it. The icon comes back when the Explorer starts again. It is drawn in the middle grey that stands out
on a light and a dark taskbar alike.

**Opening the app on a Mac while the daemon runs** (`crates/desktop`, 2026-12-30): the daemon is a program of the app
and has an icon in the menu bar, so for macOS the app runs as soon as the daemon does. A click in the Finder then starts
nothing: macOS only tells the running program (`applicationShouldHandleReopen`), and the daemon opens the window. For
the same reason it does so with `open -n`: without it, the menu bar's **Open Asya Drive** and a click on a notification
would open nothing either. A window that is open is found by the new one, which hands over to it. A bundle of its own
for the daemon would avoid this, but the file provider belongs to the app that holds it, and the daemon has to be a
program of that app. Found by the test of the package, where the daemon runs first.

**The menu bar on a Mac** (`crates/desktop`, 2026-12-30): macOS lets only a program's first thread draw. The daemon's
own work therefore goes to another one (`main_thread::on_a_thread_beside`), and the first is there for AppKit, as a
program without a place in the Dock. When the user logs out macOS would end such a program on the spot; it is told to
wait, the daemon stops as it does for any other end, and then macOS gets its answer. The icon is given as a shape,
which macOS colours to fit the menu bar.

**The window** (`crates/desktop`, 2026-12-30): a click in the tray or on a notification starts the window's program,
whether one is open or not; the second one hands over to the first and ends, and the click's right to the focus goes
along (`AllowSetForegroundWindow`). On a Mac `open` with the app's own path does both.

**The window's program** (`app/`, 2026-12-30). What is Linux's own (the bus, the portals, Wayland and X11) is in files
of its own beside those for the other two; the QML is the same everywhere. What was decided while it was written:

- **One window.** The first one holds a place of its own, a pipe or a socket as the daemon's but with another name. A
  second start asks there who holds it, lets that one come to the front, passes on what it was started for, and ends.
- **Its own files** are in the state folder of the core (below). On a Mac and on Windows they are kept private by the
  folder they are in. The window's size and place are also saved when the session ends, not only when it is closed.
- **Choosing a file or folder** is the system's own dialog, through Qt's platform plugin and not Qt's own drawn one:
  people know theirs, and it has their places. Pages open through the same code as the daemon's (above).
- **A pasted secret** goes to the daemon through a pipe where Linux has a sealed memory file. The daemon reads no more
  of a pipe than a client file or a secret can have.
- **On the clipboard** a copied secret is marked so that Windows' history and other computers do not get it, as
  password managers do it. The mark for a Mac's clipboard programs is set too; that it arrives is not verified.
- **Light, dark and contrast** come from the system's settings and change while the window is open.
- **The network guard** (Qt may load only plugins that are Qt's own) trusts the folder that Qt itself was built with.
  Linux also asks who owns it; on the other two Qt is part of our package, and who can write there can replace the
  program too.
- **No terminal on Windows:** the window's log goes nowhere there until it is decided where it belongs.

**The core** (`crates/core`, 2026-12-30). What was decided while it was written:

- **The state folder** is `%LOCALAPPDATA%\Asya Drive` on Windows, which does not follow the user to another computer
  as `AppData\Roaming` does, and `~/Library/Application Support/Asya Drive` on a Mac: databases that know this
  computer's files belong to it alone. Neither can be in a sync folder, for both places are refused as one.
- **The files in it** are reached through a folder that is held open (`own_folder`). On Linux and a Mac that is a
  descriptor; Windows opens by path, so there the folder is opened so that nobody can rename or remove it meanwhile,
  and its path stays right. It is closed to other users when it is not already. A file is replaced in one step there
  too; when a virus scanner has it for a moment, that is tried again for 0.3 seconds.
- **The disks** (`crates/local`, `disks`): how much is free, whether the disk of a folder is connected, and whether two
  folders can hold the same file, is asked of each system in its own way, so that a disk that was removed is told as
  removed and never as an emptied folder.
- **A problem report names nobody there either.** The user's name is in the path of the home folder on every system,
  and may have spaces on Windows and a Mac; the names of servers and of the computer are left out in Windows' spelling
  too (`\\server\share`, and with the backslashes doubled, as in the text of an error).
- **The folder that is proposed** has none of `/ \ : * ? " < > |` in its name on any system, though an organisation's
  name may have them, and on Windows no dot at its end, which Windows would drop.
- **A path is shown whole on Windows**, where nobody knows `~`; on a Mac it is shortened as on Linux.
- **The tests** run with a password store in memory on both, never the user's own; those that are about the bus, the
  keyring's dialogs and systemd are Linux' alone.

**The daemon and its clients.** The interface stays D-Bus's messages with `zbus` on both sides, without a bus
(peer to peer): one description of it, one set of types and tests. What a bus gives has to be replaced: the
name's owner by the pipe or the socket, of which there is one; the sender of a call, which such a connection
does not have, by the process at its other end, asked once when it connects. The window and the CLI start the
daemon when nobody answers. Built 2026-12-30 (`crates/ipc/src/direct`, `windows`, `macos`):

- **One daemon for a user**, not for a session as first planned: a user can be logged in twice, and the databases
  and the folders are the user's. Windows: the pipe has the user's id in its name, and whoever makes the first of
  that name has it until the last is closed. macOS: a lock on a file beside the socket.
- **Who gets in.** Only the user may open the pipe, no other computer, and no program kept in a sandbox (an app
  container or a low level of trust). The socket is in the folder macOS keeps for each user (`DARWIN_USER_DIR`), in
  one of ours that nobody else can enter.
- **Who is at the other end** the system says, and each side asks before a word is said: the process has to run as
  the same user, and to be our program in the same folder as this one. As on Linux, any other program of the user's
  may make only the calls that are open to all. macOS names the process by a token, not by its number, which could be
  another's by then; Windows' process is held open so that its number is not given again. **A signature is not
  asked for**: without a paid certificate every program can carry one like ours. What this does not stop is a program
  of the same user that writes over ours or into it, which could read the files by itself.
- **The daemon gets nothing of the program that starts it** (2026-12-30). A script that reads the CLI's output waits until
  nobody has that pipe open, so a daemon that got it would keep the script waiting for as long as it runs. Windows: Rust's
  `Command` always lets every handle be inherited that can be (its switch for that is not stable yet), so
  `crates/portable` calls `CreateProcessW` itself and names the one handle that is: `NUL`. The daemon starts the window in the
  same way. macOS: the standard three are `/dev/null`; whatever else came from the caller is marked to be closed, and
  the daemon has a session of its own, which the end of the terminal doesn't reach.
- **A file is handed over open**, as on Linux: a socket carries it. A pipe does not, so the message has the number of
  the caller's handle, and the daemon has Windows copy it out of the caller's process, never out of its own. Only a
  file or a pipe is taken.
- **Nobody holds the others up.** Each client has a queue of its own for what the daemon tells. One that lets 4,096
  events wait, or takes nothing for thirty seconds, is disconnected; it then connects again and reads everything anew.
  When the daemon stops, each has a second to hear the last event and get its answers.

**The daemon's program** (`daemon/`, 2026-12-30). What it does and in which order is the same everywhere
(`service.rs`): it takes its place, starts the core, and stops the core before it gives the place up. The bus is in
`service/linux.rs`, the pipe and the socket in `service/direct.rs`; what it asks of the computer is in `machine/`.

- **The end of the session** is told to windows on Windows and to the first thread on a Mac. The daemon therefore
  works on a second thread everywhere but on Linux, and the first one waits (`asya_drive_desktop::main_thread`): on
  Windows with a window that is never shown. Windows ends a program as soon as that window has answered, so it answers
  only once the core has stopped. So does the Task Manager's question to end. Our installer uses "Quit" (§9).
- **No terminal.** On Windows it is a program without one, or every login would open a black window. `--help` and
  `--version` still write to the terminal they were typed in.
- **The command line** (`cli/`) is the same program with the same answers. Only what belongs to a system is said in its
  words: where start at login was turned off, which keychain is locked, which disk is good for a sync folder, why
  Windows takes no such name. A typed secret is hidden in Windows' terminal too.
- **Start at login** is offered only by a build for users: one from a developer's folder would leave an entry for a
  program that is gone tomorrow.

**Keys.** Credential Manager takes at most 2,560 bytes for one entry, which a refresh token with its
client secret can pass; a longer one goes into several entries (`crates/secrets/src/vault/parts.rs`). New parts get
new names, then the entry that leads to them is replaced in one step, then the old parts go: a crash in between leaves
the old key whole or the new one. The entries stay on this computer and are open while the user is logged in.

The login keychain is used on macOS, as the newer one needs a paid certificate. It can be locked, and macOS knows a
program without such a certificate by its very code: after an update it asks once whether the new version may read what
the old one stored. Both are told as a locked store, so the question comes only when the user goes on to unlock it.
Work the user did not start turns the system's questions off for its calls. Neither system tells of a change, so who
waits for one looks every five seconds.

**Proof.** The crates' tests, the engine's simulation and the planted faults run on `windows-2025`, `macos-26`
and `macos-15-intel` in CI; Windows also in a virtual machine of our own, where the power can be cut. A
milestone W2 is done when a crash at every single step loses nothing on NTFS and on APFS.

## 9. Packaging

| Package | Mode | Notes |
| --- | --- | --- |
| **Flatpak** `io.github.dogusp.AsyaDrive`, on GitHub (not on Flathub: the owner, 2026-12-31) | sync folders | Qt from the current KDE runtime branch (a library, not the desktop) |
| **AppImage** (x86-64, glibc 2.34 and newer), on GitHub (2026-12-31) | sync folders and files on demand | one file with its own Qt; nothing is installed |
| **.rpm** (Fedora, openSUSE) and **.deb** (Debian, Ubuntu) | sync folders and files on demand | the systemd user unit, the D-Bus activation file; FUSE |
| **.exe** (Windows 10 1809 and newer, x86-64) | sync folders and files on demand | Inno Setup, for one user, with its own Qt |
| **.dmg** (macOS 14.4 and newer, both processors) | sync folders | an app with its own Qt; the File Provider extension is built but left out (below) |

**Flatpak permissions** (`finish-args`), each with its reason:

| Permission | Why |
| --- | --- |
| `--share=network` | talking to the provider |
| `--socket=wayland`, `--socket=fallback-x11`, `--share=ipc`, `--device=dri` | the window |
| `--filesystem=home` | sync folders are picked anywhere in home, and portal document paths cannot be watched with inotify; a folder outside home needs `flatpak override`, and the app says so. Write access to home also reaches autostart and shell start-up files: the sync root rules (§6) keep remote content out of them |
| `--talk-name=org.freedesktop.secrets` | the refresh token in the user's Secret Service (§8) |
| `--talk-name=org.kde.StatusNotifierWatcher` | the tray icon; the item registers under its unique bus name, so no wildcard `--own-name` |
| `--system-talk-name=org.freedesktop.login1` | `PrepareForSleep`, to scan after resume, and the delay inhibitor that lets transfers pause first (§8) |

KDE's runtime adds permissions of its own to every app: talking to three names on the session bus
(`com.canonical.AppMenu.Registrar`, `org.kde.kconfig.notify`, `org.kde.KGlobalSettings`), and reading
`kdeglobals`, which lies in home anyway. Asya Drive uses none of them. The manifest cannot take them back:
Flathub's linter refuses `--no-talk-name` (tried 2026-12-30). The package's check knows these and no others.

Notifications, background running, trash, metered network and the light/dark preference go through
portals and need no permission. Flathub's linter is run on this list with every build: it knows what goes wrong in a Flatpak, also
in one that isn't offered there.

**How the packages are made** (2026-12-22; the files and the steps are in `packaging/README.md`):

- **Three native packages**: `asya-drive-daemon` (the service, its unit and activation file, no Qt),
  `asya-drive` (the window) and `asya-drive-cli` (the command line, no Qt). The last two need the
  first in exactly their own version. Someone with a desktop installs `asya-drive` and gets what it
  needs; a server installs `asya-drive-cli` and gets no Qt.
- **Two optional add-ons** (2026-12-30): one for Dolphin and one for GNOME Files, built by
  `packaging/file-managers.sh` as a source package of their own, so that the three above never need KDE's or
  GNOME's libraries. Asya Drive never needs them. A Flatpak can't bring them: a file manager loads its add-ons
  from the system.
- **Built for** Fedora 45, openSUSE Tumbleweed, Debian 13 and Ubuntu 26.04 LTS, each in its own
  container against its own Qt. A `.deb` fits only the release it was built for, so its version
  names it (`-1~debian13`). Debian 13's Rust is older than our minimum: there the compiler comes
  from trixie-backports, everything else from the release.
- **One build for all**: every package runs `packaging/build-programs.sh` and
  `packaging/install.sh` on the same source archive and the same archive of vendored crates,
  without a network, with the distribution's own hardening flags. GCC's LTO is off (the window is
  linked with lld, which cannot read GCC's LTO objects); Rust's is on.
- **One version**, `[workspace.package] version` in `Cargo.toml`; the packages' versions are
  derived from it (`0.1.0-dev` becomes `0.1.0~dev`, which sorts before `0.1.0`), and a check in CI
  compares it with `Cargo.lock`, `CHANGELOG.md`, the AppStream releases and a release's tag.
- **An upgrade restarts a running daemon**, a removal stops it; neither touches the user's files,
  and installing enables the unit for nobody ("Start at login" is each user's choice).
- **"Start at login" outlives a removal** (2026-12-31), like the other settings, and the packages see to it, not the daemon: afterwards
  a unit that the package disabled looks the same as one the user disabled, so a daemon that turned it on again could undo the user's own
  `systemctl --user disable`. The .rpm therefore doesn't use `%systemd_user_preun`, which disables the unit for every user who is logged in
  (`remove-user-units` in systemd's `systemd-update-helper`); it only stops it, as the .deb does. The link in the user's
  `default.target.wants` stays and does nothing until the unit is there again. On Windows the entry in the `Run` key has to go with the
  program: the uninstaller leaves the empty file `start-at-login` beside the accounts if the service did start at login, and the next first
  installation turns it on again and deletes the file; an update only deletes it. On a Mac the agent's file stays unless the user turns it
  off. A removal of 1.0.0's .rpm or on Windows still loses it: the scripts of the version that is removed are the ones that run.
- **Before the programs are removed, folders with files on demand become ordinary ones** (2026-12-30), or their files would stay in
  a folder nobody finds (Linux), or be placeholders that nothing fills any more (Windows, macOS). That is
  `asya-drive-cli before-removal`, as the user whose folders they are and with that user's session (Linux: `XDG_RUNTIME_DIR`), while the
  daemon and the mounting program are still installed. On Windows the uninstaller calls it. **The scripts of the .rpm and the .deb
  don't**: they run as root for all users at once, can ask nobody, may come after the command line is gone, and must neither fail nor
  touch a home folder. There the user runs it before, as the guide says; the package tells how to get the folder back after a removal
  without it (`packaging/README.md`). A Mac has no uninstaller (below).

  | Call | What it does |
  | --- | --- |
  | `asya-drive-cli before-removal --check [--json]` | says how many files are online only and in which folders; changes nothing |
  | `asya-drive-cli before-removal` | says the same, asks at the terminal, then does it |
  | `asya-drive-cli before-removal --yes --online-only N` | does it without asking, if no more than `N` files are online only: the number that was shown to the user. Without `--online-only`, `--yes` is enough only when there are none |

  | Exit status | Meaning |
  | --- | --- |
  | 0 | done, and the daemon has ended; with `--check`: no file is online only, so nobody needs to be asked |
  | 1 | failed or refused (a program uses a file: it is named; a disk is away; an account was signed out meanwhile and its files are still being moved); the reason is on the standard error. Nothing has changed, or is put back by itself: a folder that fails after another was done |
  | 2 | wrong arguments |
  | 3 | the daemon can't be reached or started. Nothing has changed |
  | 7 | files are online only and that was not confirmed: the answer was no, there is no terminal, or there are more than `N`. Nothing has changed |
  | 8 | every folder is an ordinary one, but the daemon still runs. It has to be ended before its programs are removed |

  `--json` prints `{"online_only_files", "online_only_bytes", "folders": [{"account", "name", "path", "online_only_files", "online_only_bytes", "unreadable_folders", "gone_from"}]}`
  with every folder that is brought back. On 1 and 7 a removal with somebody in front of it stops and says so; one without
  goes on, but for the Windows uninstaller, which stops on 1 and 3 as long as nobody said otherwise. After a removal without the call, on Linux, the note in the folder says where the files are.
  Online-only files leave the folder and stay on the drive; what is on this computer stays, and so do accounts and sign-ins. When Asya Drive is
  installed again, or started because the removal was given up, each folder is merged with its drive and kept as it was before,
  with the folders left out and what is always kept. A folder that waited for its user to confirm it, as its state database was lost, still
  waits for that (`Again` stays `Again`). So does one whose database can't say which folders were left out: they would all be downloaded.
  `unreadable_folders` counts what nobody can look into; an online-only file in there stays as an empty one. `gone_from` is where the files had been of a
  folder that is certainly gone.
- **The Flatpak exports an activation file**, without `SystemdService=`: the host's session bus
  then starts the daemon in the app's sandbox when the window asks for it. This needs no
  permission. The Background portal stays the way to start it at login (M6).
- **In the Flatpak the window recognises the daemon by a handshake** (2026-12-31, §4, "The Flatpak handshake"), not by a wider permission. Until
  then the Flatpak was built and checked, and in no release. It is a file on GitHub, so nothing updates it by itself: a new one is
  downloaded and installed over it, as with the .rpm and the .deb (DESIGN §21).
- **In the Flatpak a new version is installed with `flatpak install --user ./io.github.dogusp.AsyaDrive-*.flatpak`**, over the old one:
  Flatpak takes a bundle of an installed app with another commit as its update (`flatpak_dir_install_bundle`, read on 2026-12-31).
  `flatpak update` has no remote to ask.
- **CI builds, checks, installs, upgrades and removes every package** on each push and publishes
  none of them. The release workflow makes a draft only, and only the owner can start it.

**The AppImage** (designed and written 2026-12-31, neither built nor tried yet; `packaging/appimage`): `Asya-Drive-<version>-x86_64.AppImage`,
for distributions without a package of ours. It is one file, and its programs run from a mount that each start makes anew and that is gone with that
program. So nothing keeps a path inside it, and whatever has to start Asya Drive later starts the file (`crates/portable/src/appimage.rs`).

- **The build says that it is one** (`ASYA_DRIVE_INSTALL_KIND=appimage`), not `$APPIMAGE`: every program started from another AppImage, a
  terminal's shell too, inherits that variable. `$APPIMAGE` is believed only for the file's place, and only when `$APPDIR` is the very folder our own
  program lies in (`usr/bin` below it), not one above it.
- **The window recognises the daemon by the handshake of the Flatpak** (§4). The check through systemd needs a unit file that only root can write; the
  check of our own programs needs one common file, and each start has another mount. The key is in `$XDG_RUNTIME_DIR/asya-drive` (0700), which no sandbox is given. Both folders have to be real ones, this user's,
  and closed to all others; else there is no key, and nothing is written there.
  It keeps other sandboxed programs out, not the user's own unsandboxed ones: those can read the key, as they could run `asya-drive-cli`.
  The daemon asks the mounting program for the same proof, with that service's own name.
- **The bus starts the daemon and the mounting program** though nothing is installed: D-Bus reads services of one session from
  `$XDG_RUNTIME_DIR/dbus-1/services` (dbus-daemon(1), "transient services"; dbus-broker's launcher reads the same folder). Whoever is about to start one of them, and each start of the window and the daemon, writes the two there and has the bus
  read them (`ReloadConfig`), as the folder isn't watched. They start the link `$XDG_RUNTIME_DIR/asya-drive/program`, which leads to the file and is replaced in one step.
  That folder comes before all others, and it goes only at the user's last logout, with lingering (`loginctl enable-linger`) not even then. So the daemon takes both
  services and the link away when it was told to quit, by the user or by `before-removal`, before it gives its name up; only what says what ours say, or leads to our
  file. The next start puts them back. Who only looks whether the daemon runs (`cli quit`) writes nothing. A daemon that ends in another way (a signal, the logout) leaves them, as it is
  to be started again. When a package or the Flatpak is installed, ours are not written, and those still there are taken away: the bus says so, and where ours hide the other one from it, the
  service files in the data folders do. An AppImage that was deleted without quitting first can leave them until the last logout; the guide says to quit.
- **Start at login** is an entry in `~/.config/autostart` (freedesktop's Autostart specification), as there is no unit to enable. It names the
  file, with `TryExec`, so a file that is gone starts nothing and gives no error. The next start of a moved or renamed file writes the new place into it;
  an entry that the desktop's settings turned off stays off. Without a desktop nothing reads the entry; a server uses the .rpm or the .deb.
- **What the unit of the packages gives the daemon and this one lacks:** the system call filter, the limits on kinds of sockets, namespaces, writable and executable memory, realtime scheduling and
  setuid files, `LockPersonality`, and its place among the background services. They are seccomp filters or come from systemd; a filter of our own would reach the window too, where the
  daemon starts it itself. The programs set what they can: no core files (`RLIMIT_CORE` 0) in the daemon and in the mounting program, the daemon's memory closed to others
  (§12), and **no new privileges** (`PR_SET_NO_NEW_PRIVS`) for the daemon, where the user's systemd is on the bus (`hardening::gain_no_rights`). There systemd starts the window and the
  browser. Without systemd the window is the daemon's child, and what mounts that AppImage (type2-runtime) needs the setuid `fusermount3`, which this would stop: it is left out there. The mounting
  program never has it, in the packages neither, as mounting is what it is for.
- **After a crash** the daemon's own parent starts it again, as on Windows and macOS (§8), since no systemd unit does.
- **Files on demand** need the system's `fusermount3`, as in the native packages. The daemon says so when it is missing (`no_fuse`, DESIGN §20.7), and
  everything else works. The AppImage itself needs `fusermount3` or `fusermount` to open. Where there is none, it can be unpacked once with
  `--appimage-extract`; `AppRun` in that folder then stands for the file. `--appimage-extract-and-run` is not for Asya Drive: it removes the
  folder under the daemon.
- **An update** replaces the file after Asya Drive was quit. A running one keeps the file it was started from open, and a file replaced meanwhile counts from the next
  start on. The `.zsync` file beside it lets tools such as AppImageUpdate fetch only what changed, when the user starts them; Asya Drive never does.
- **Removing it** is turning off "Start at login", quitting (or `cli before-removal`, which quits too) and deleting the file. An entry left behind does nothing.
- **Built** on Rocky Linux 9, for glibc 2.34 is the oldest that Qt's own build for Linux (6.12.1) runs with, from the same sources and by the same script as the other packages, without a
  network. What the build image has besides Rocky's packages, the Rust toolchain too, is fetched by address and SHA-256 (`packaging/appimage/build.txt`). `lay_out.py` takes the parts of Qt that the window uses and follows what each needs. It stops at a library that is on none of its two lists: what every desktop has and
  its graphics driver shares stays the system's, the rest is carried. The programs find them by their own path (`DT_RPATH`, which counts for libraries without one too); `AppRun`
  sets no variable, as it would reach every program that Asya Drive starts. The window clears Qt's variables, as in the `.exe`.
- **Licences:** the program at the start of an AppImage has libfuse linked into it (LGPL 2.1). Its source and that of everything in it is offered with the release, as Qt's is.
- **Sources**, read on 2026-12-31: type2-runtime 20251108 (`runtime.c`), dbus-daemon(1), dbus-broker's `launcher.c`, glibc's `dl-load.c`, the Desktop Entry and Autostart
  specifications.
- **Tests:** `crates/ipc/src/linux/appimage.rs` on a private bus, `crates/desktop/src/linux/entry.rs`, `packaging/tests/test_appimage.py`, and `packaging/tests/appimage_checks.py` with
  the built file on Debian.

**The .exe and the .dmg** (written 2026-12-30, neither built nor tried yet; the files and the steps are in `packaging/README.md`):

- **Windows: Inno Setup.** It is free, maintained for decades, makes one file and
  has a script for what is special here. An MSI installs for the whole computer in practice; MSIX needs a certificate, and its
  virtual registry hides the entries that Explorer has to see.
- **For one user, without an administrator**, in `%LOCALAPPDATA%\Programs\Asya Drive` and nowhere else. Everything needed works so: the `Run` key,
  toasts, and the Cloud Files API. As the place is fixed, all in it is ours, and an update can build it anew.
  Setup refuses that folder when it has files and Windows knows of no Asya Drive there.
- **The installer turns nothing on.** Starting at login is written by the daemon when the user wants it. The command line isn't put on `PATH`: the
  folder also holds Qt's libraries, which other programs would then find.
- **An update is whole or it didn't happen.** Setup ends the window and the daemon (as a click and as "Quit" do; after thirty seconds by
  force, which the sync is made for), then:
  1. The three programs get names that nothing starts (`.aside`): Windows follows a moved program from the Start menu, and one that
     ran from there would write that place into the `Run` entry.
  2. The folder is renamed to `….before1`, or the next free number, which works only when nothing in it is in use. As long as it has
     `asya-drived.exe.aside`, it is the version that counts.
  3. The new version is copied into an empty folder: first the list of its files, last its programs, and of those the daemon last. So nothing starts at
     login before everything it needs is there.
  4. `asya-drived.exe.aside` is deleted: the new version counts. Only then is the daemon started, if it ran before and Setup has no
     administrator's rights. The rest of `….before1` is cleared by its own list; a file somebody else put there moves over.

  When copying fails, 2 and 1 are undone and the daemon is started again. When the computer goes off in between, Asya Drive may not start
  until Setup is opened again. That first asks whether the new version is complete, which Inno Setup's `unins000.dat` says, as it is filled last. If so the new
  one stays; if not the old one comes back, and Setup goes on. A folder that something keeps from being deleted is in nobody's way. A first
  installation that was cut off is cleared when only our files are in it. Only one Setup or uninstaller of a user runs at a time. **An older version is
  refused**, for it can't read a newer one's databases.
- **No program of ours stays in the folder it was started in** (Windows). It could not be renamed then, and a browser that we opened would be in it
  too. The daemon and the window go to Windows' own folder when they start, and what they start begins there.
- **Inno Setup's `RedirectionGuard` is off.** The programs that Setup starts would inherit it, and the daemon could then open no folder behind a
  junction that the user made, such as a sync folder on another disk. It protects installers that write where others can; this one doesn't.
- **The uninstaller** asks `before-removal --check` how many files are online only and says so before anything is changed or closed; after a "no" the service is as
  it was. Then it closes the window, runs
  `before-removal` with that number, ends a daemon that still runs (by force after thirty seconds), and removes the programs, the `Run` entry and what is left of this user's folders
  in `SyncRootManager`. If the folders can't be given back it stops, also without a window, unless the user goes on, or `/REMOVEANYWAY` is
  given. Without a window it goes on with online-only files, which are on the drive. **Accounts stay** unless the user says otherwise (`/REMOVEDATA`):
  then the state folder and the saved sign-ins go, but only once the folders were given back.
- **macOS: one app for both processors**, laid out by Qt's `macdeployqt`: the window is its program, the daemon and the command line are beside
  it, as each looks for the others there. It starts at login through the daemon's own launch agent (§8); the package adds nothing.
- **Signed from the inside out, in the hardened runtime.** Without a certificate the signature is ad hoc, which Apple silicon needs to start a program
  at all, and the window has the one exception it needs then to load Qt (`disable-library-validation`). With a
  "Developer ID" certificate there is no exception, and with a key of App Store Connect Apple checks app and image (notarisation). Neither exists yet.
  Both would be secrets of the environment `release`, for a job that only signs what another machine built: cargo runs other people's code.
- **A packaged window uses the Qt it came with.** With that exception, and on Windows in any case, Qt's variables (`QT_PLUGIN_PATH` and its
  like) would let any program put a library into our window, whose wishes the daemon believes. On Windows and macOS the window takes them out of
  its environment before Qt starts, and refuses `-platformpluginpath` (`app/cpp/own_qt.*`), and in the AppImage too. In the other packages for Linux Qt is the system's, and the network guard judges it.
- **The File Provider extension is in every package** (2026-12-31). macOS takes it with a signature without a certificate too: tried with a real
  drive. The build stops when it is missing, as without it no file on demand can be shown.
- **A Mac has no uninstaller:** the app is dragged away. The guide says what comes before (`before-removal`) and what stays.
- **Not signed by a company the system knows**, so Windows' SmartScreen and macOS' Gatekeeper warn once for each version. The guide shows what they
  say; every file has a checksum. A certificate costs money each year and is the owner's decision.
- **Qt's licence** (LGPL-3.0): Qt is in shared libraries that the user can replace; its licence texts, the list of its parts and where its source is are in the
  package's folder `licences`, and a release has Qt's source archives beside the packages. The build stops when a part of Qt has a
  licence without its text.
- **Microsoft's runtime libraries** (2026-12-30, the owner). The `.exe` carries `vcruntime140.dll` and its like. The GPL's exception for system libraries doesn't hold for
  libraries that come with the program (the FSF's FAQ, "WindowsRuntimeAndGPL"). So the copyright holder gives an additional permission for them under
  section 7, in the FSF's own form: the file `ADDITIONAL-PERMISSION`, beside a `LICENSE` that stays word for word the GPL's, and in every package for
  Windows and macOS. `license` in `Cargo.toml` stays `GPL-3.0-or-later`, which is true with and without it. The file isn't called `LICENSE-…`, so that
  programs that read the licence by file name still find the GPL. The other way was Qt's MinGW build, whose libraries need no permission: another
  compiler than the one CI tests with. Code under the GPL of somebody else can't be taken in without their consent to the permission.
- **CI** builds both, installs, starts, updates and removes them (`installers.yml`), and publishes nothing. There is no released
  version yet to update from: the older one in this test is the same build under the version 0.0.1.

**Qt:** 6.8 is the oldest Qt we build against. Native packages therefore need Debian 13 or newer,
Ubuntu 25.04 or newer, or a current Fedora or openSUSE; older releases (Ubuntu 24.04 ships Qt 6.4)
use the Flatpak.

**The window is tied to its Qt minor version** (2026-12-15, the code review). The window reaches
the compositor and the X server through Qt's QPA interface (`qpa/qplatformnativeinterface.h`,
DESIGN §4.1), which Qt keeps stable only within a minor version, and it calls virtual functions
of it. A native package is therefore built against one Qt and runs only with that Qt, exactly as
every distribution handles programs that use Qt's private API:

- **Fedora and openSUSE** (changed 2026-12-22): at least the Qt built against and below the next
  minor, for Qt Gui and for the QML modules: `(qt6-qtbase-gui >= 6.12.1 with qt6-qtbase-gui <
  6.13~)` (openSUSE: `libQt6Gui6`, `qt6-declarative-imports`). Until 2026-12-22 this said the exact
  patch version, as Fedora's guideline asks of its own packages, which Fedora rebuilds with every
  Qt update. Nobody rebuilds ours that way: an exact pin would hold back each Qt patch release,
  security fixes included, on every machine with Asya Drive. The interface we use is stable within a
  minor version, so that is what is pinned. A new Qt minor needs a new build.
- **Debian and Ubuntu**: `Depends: qt6-base-private-abi (= <the Qt version built against>)`, the
  virtual package Qt's core library provides for this (Debian 13: `libqt6core6t64` provides
  `qt6-base-private-abi (= 6.8.2)`, checked in a `debian:trixie` container on 2026-12-15); a Qt
  transition rebuilds it.
- **Flatpak**: nothing to do: the runtime pins Qt, and a runtime update is a new build.

The build also refuses a Qt Gui without Wayland or X11 support (`QT_CONFIG(wayland)`,
`QT_CONFIG(xcb)`); Debian 13's and Fedora's Qt have both (Debian 13 checked in the same container:
`QT_FEATURE_wayland 1`, `QT_FEATURE_xcb 1`).

## 10. The interface

Our own controls on Qt Quick's Basic style, one `Theme` singleton with light and dark tokens,
bundled fonts, keyboard-first, accessible (AT-SPI through Qt). Screens: accounts, status (up to
date / syncing / paused / needs attention), recent activity, conflicts, selective sync, settings.
A notification when something needs the user; silence otherwise.

- **Language: English only** (the owner's decision, 2026-12-15): the interface, notifications,
  the CLI and every message are in English; no translations and no language setting. The core
  returns typed errors; the window turns them into words.
- **Text from content is plain text:** file, folder, account and sharer names and server messages
  are always shown as `Text.PlainText` (our label control's default), so a name that looks like
  HTML cannot load an image from the network. The QML engine gets a network access manager that
  refuses every request: the window only talks D-Bus. Notification bodies are escaped (`&`, `<`,
  `>`) only when the server announces `body-markup`; summaries are plain text and length-capped.
  Control characters (C0, C1, DEL), bidirectional overrides and isolates (U+202A–U+202E,
  U+2066–U+2069) and the line and paragraph separators (U+2028, U+2029) are shown escaped in the
  window and notifications; ordinary marks (LRM, RLM, ALM) are left alone there (logs escape
  more, §12). Every name placed
  inside a sentence is escaped first and then wrapped in an isolate. A notification's action is
  accepted only from the notification server or the portal, and only for one the daemon sent.
- **Opening files from the cloud:** through the OpenURI portal with an fd. Executables, scripts,
  `.desktop` files, AppImages, `.flatpakref`/`.flatpakrepo` and anything with an exec bit are never
  opened, only shown in their folder. Without the portal, "show in folder" uses
  `org.freedesktop.FileManager1.ShowItems`, `xdg-open` is used on a sync root only and never
  through a shell, and single files are not opened.
- **Diagnostics:** "Save diagnostics" writes an archive the user can attach to a bug report, built
  from an allow-list of fields: version, distribution, desktop, settings, accounts and recent logs. It is
  put together from single facts (2026-12-29), never by taking things out of a dump: values of closed
  lists, numbers, and yes or no; accounts are numbered, storage is in whole GB. No time of day is in it, with the names or without:
  facts have "minutes ago", and a line of the log says how long before the newest line it was logged, because
  what a bug needs is the time between two lines.
  - *The log.* The daemon keeps its newest lines in memory, in their parts (`crates/log`, `recent`): `info` and up of
    our crates, `warn` and up of others, whatever `ASYA_DRIVE_LOG` says; at most 2,000 lines and 1 MiB. In the
    report a line has its time, level, target and message, and of its fields only the listed ones; the others
    are named as left out, so a new field stays out until somebody lists it. A library's message is left
    out always. This holds because our messages are fixed sentences: a test (`crates/log/tests/messages.rs`)
    reads the sources and refuses a message with anything but a constant in it. The same test holds the list of
    all that is logged under the names a report shows as words (`reason`, `code` and the like), so a new one
    needs somebody to say that it can't be a name of the user's.
  - *The final pass* goes over each text the user let in with the names, not over the whole report. It knows
    the ids in the account file (the user's own Google project by its ID and its number too), the home folder, the
    computer's name and the network in its host name, and otherwise goes by shape. It
    takes out too much rather than too little; a host name that looks like a file name, without a port or `://`,
    is not recognised.
  - *The archive* is a tar file in a gzip file, stored without compression and written by `archive.rs`: a few
    text files of at most 512 KiB each need no compression crates.

  Account e-mail addresses and display names, sync root paths, file and folder names are left out unless
  the user ticks a box; item, tenant and drive ids, host names, the device
  name and the user's name in `/home/<user>` paths are always replaced. Free-text server messages,
  skipped-file patterns and conflict copy names count as names. Never included: environment
  variables, the machine id, the state database (it holds pre-authenticated upload URLs) and
  anything from the keyring. The final pass removes anything shaped like a
  token (`eyJ…`), `code=`/`state=` values, `tempauth` and SharePoint or OneDrive content URLs; a
  test plants a fake token in every source and checks the archive. The archive is shown to the
  user before it is saved; nothing is ever sent by the app.
- **The CLI** covers what a headless machine needs: sign in (device code), status, pause and resume,
  selective sync, conflicts.

## 11. Quality

- `cargo fmt`, `cargo clippy -D warnings`, `cargo test` in CI: a Debian 13 container with its own
  Qt 6.8 (the oldest we support) and a current Fedora container with its own Qt (the newest).
- The engine is tested against an **in-memory fake `Remote`** and a temporary local folder:
  scripted scenarios (rename on one side while editing on the other, offline edits, crashes in the
  middle of a plan, inotify overflow, names one side cannot hold, a reboot that renumbers devices,
  an editor's save by rename, a reused inode, hard links, a failing trash, a save between the scan
  and a replacement or a trashing, a folder swapped for a symbolic link before a write, a refused
  sync root, signing in again as another account, a missing root located as a different folder or
  downloaded again while its disk is unmounted, excluding a folder that holds files only on this
  computer, an Undo window interrupted by a quit or a sign-out, a move across Btrfs subvolumes, a
  pattern added that matches synced files and removed again, a remote file named like our
  temporary files, a safety stop that grows before it is approved, a conflict copy edited during
  its Undo window, a folder swapped between its check and its use) and
  **property-based tests** (`proptest`) that apply random changes to both sides and check that a
  sync converges and never loses content.
- Provider clients are tested with recorded responses (`wiremock`); an opt-in integration test runs
  against real test accounts, never in public CI.
- The app runs on GNOME and KDE Plasma before a milestone is done; others (a tiling window manager,
  a headless session) before a release.
- Logs (`tracing`) never contain tokens or file contents; file names only at debug level.

## 12. Secrets in memory, logs and files

- The daemon calls `prctl(PR_SET_DUMPABLE, 0)` at start; the systemd user unit sets `LimitCORE=0`
  and `NoNewPrivileges=yes`, with a system call filter (`@system-service`), restricted address
  families and W^X memory; namespace-based options are left out because user units cannot rely on
  unprivileged user namespaces (`packaging/systemd/asya-drived.service` gives each reason). A crash
  leaves no core dump holding a token for systemd-coredump or
  ABRT to keep or upload. The daemon sets the limit of core files to 0 itself too, and in the AppImage, which has no unit, what else it can (§9, "The AppImage", says what is
  missing there). On a Mac no core file is written (`RLIMIT_CORE` is 0). On Windows no report of a crash is
  made, and should Windows make one all the same, it is told to leave out the heap; another program of the same user
  can read the daemon's memory there as it can every program's. Where this fails the daemon does not run.
- Tokens are held in zeroising, redacting types (`secrecy`), so `{:?}` cannot print them. The
  Secret Service client also wipes the session's private exponent, the shared value in each form
  it holds it, the HKDF input and state, the AES key and every plaintext buffer it fills; copies
  the arithmetic and cipher crates make in registers or on their stack are beyond its reach.
- Other programs of the same user are inside the trust boundary of the Secret Service: they can
  read an unlocked keyring, plant items, or claim `org.freedesktop.secrets` where no service runs
  (§8, "Who else can reach the tokens"). The daemon therefore checks the identity behind every
  token it loads or refreshes against the one recorded for the account, and refuses a mismatch.
- Logging is one shared crate, `crates/log`, used by the daemon, the window and the CLI. Logs go
  to standard error only, which the journal collects under systemd; there is no log file.
  Third-party crates log at `info` at most (spans at `warn`), whatever level the user picks (`ASYA_DRIVE_LOG`, a level
  or `tracing` directives, `info` by default; the cap is applied after the user's directives, so
  `zbus=trace` cannot raise it, and a test proves it): zbus message bodies and HTTP headers never
  reach our logs. The log formatter itself escapes every value it writes, the message and every
  field, ours or a third-party crate's: C0 and C1 controls (line breaks included), DEL, the
  line and paragraph separators, every invisible format character (Unicode category Cf and
  default-ignorable code points, bidirectional marks included), enclosing marks, and a combining
  mark that starts a value or follows three others (so marks cannot cover our quotes or the text
  beside them), so one event is always one line
  and text from outside cannot forge a journal entry, a field, or hide itself. Field values are
  quoted, a `"` is escaped in the message too, a backslash is doubled, outside text goes in
  fields and never in the format string, and each value (4 KiB) and line (16 KiB) is capped well under journald's
  line limit, whose split would start a new entry. When stderr is the journal,
  each line starts with its syslog priority (`<3>`, `<4>`, `<6>`, `<7>`), so `journalctl -p err`
  finds errors.
- The state database is created 0600 in a 0700 folder under `$XDG_STATE_HOME` (§6, "The state
  database"); the cache 0700.
