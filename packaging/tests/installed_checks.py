#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Installs the built packages as a user would, and checks what they do on a booted system.

Runs as root in the container of test-rpm.Containerfile or test-deb.Containerfile (systemd is
PID 1), started by packaging/run.sh, with the packages in /packages and their next revision in
/packages/upgrade. In order:

1. asya-drive-daemon alone installs without Qt; nothing is enabled, for any user;
2. Asya Drive installs with every library and QML module it needs; the package manager finds every
   installed file unchanged;
3. a call on the session bus starts the daemon through the installed unit, which answers its
   version; the window, hidden or shown on the desktop (screen.py), accepts it as the real
   service (its owner check against systemd) and logs no missing QML module;
4. the unit, enabled by the user, stays enabled through an upgrade, which restarts the running
   daemon from the new file and leaves the user's files as they were;
5. removal stops the daemon, removes every file of the packages, and leaves the user's files.

The user's files are the daemon's state and stand-ins, made before anything is installed, for a
sync folder (~/OneDrive) and for settings in ~/.config, Asya Drive's and another program's: after
the installation, the upgrade and the removal each of them is as it was made.

Exit status: 0 every check passed, 1 a check failed, 2 the harness could not run.
"""

from __future__ import annotations

import hashlib
import json
import os
import re
import shutil
import stat
import subprocess
import sys
import time
from pathlib import Path

# The folder run.sh mounts read-only; `python3 -I` leaves it out.
sys.path.insert(0, str(Path(__file__).resolve().parent))
import screen  # noqa: E402

UID = 1001  # Ubuntu's image has a user 1000 of its own.
HOME = Path("/home/tester")
RUNTIME = Path(f"/run/user/{UID}")
UNIT = "asya-drived.service"
NAMES = ("asya-drive-daemon", "asya-drive", "asya-drive-cli")
UNIT_FILE = f"/usr/lib/systemd/user/{UNIT}"
NAME = "io.github.dogusp.AsyaDrive.Daemon"
OBJECT = "/io/github/dogusp/AsyaDrive/Daemon"
PACKAGES = Path("/packages")
STATE = HOME / ".local/state/asya-drive"
# Stand-ins for what a user has in their home folder before Asya Drive comes, by path and content.
USERS_FILES = {
    "OneDrive/Budget 2026.ods": "numbers\n",
    "OneDrive/Documents/notes.txt": "notes\n",
    "OneDrive/Documents/.hidden": "hidden\n",
    "OneDrive/Documents/\u00c7a va?.txt": "",
    ".config/asya-drive/settings.toml": "kept = true\n",
    ".config/another-program/settings.ini": "[kept]\n",
}
# The folders that hold them. Not all of ~/.config: the user's own systemd writes there when they
# turn on start at login.
USERS_FOLDERS = ("OneDrive", ".config/asya-drive", ".config/another-program")
RPM = shutil.which("dpkg") is None
FAILED: list[str] = []


def check(name: str, passed: bool, detail: str = "") -> None:
    print(f"{'PASS' if passed else 'FAIL'}  {name}" + (f"  ({detail})" if detail else ""),
          flush=True)
    if not passed:
        FAILED.append(name)


def run(*command: str, check_status: bool = True) -> subprocess.CompletedProcess:
    result = subprocess.run(command, capture_output=True, text=True)
    if check_status and result.returncode != 0:
        print(result.stdout + result.stderr)
        raise RuntimeError(f"{' '.join(command)}: exit status {result.returncode}")
    return result


def user_command(*command: str, **env: str) -> list[str]:
    values = {
        "HOME": str(HOME), "USER": "tester", "LOGNAME": "tester", "PATH": "/usr/bin:/bin",
        "LANG": "C.UTF-8", "XDG_RUNTIME_DIR": str(RUNTIME),
        "DBUS_SESSION_BUS_ADDRESS": f"unix:path={RUNTIME}/bus", **env,
    }
    return ["setpriv", f"--reuid={UID}", f"--regid={UID}", "--init-groups", "--", "env", "-i",
            *[f"{key}={value}" for key, value in values.items()], *command]


def as_user(*command: str) -> subprocess.CompletedProcess:
    return run(*user_command(*command), check_status=False)


def wait_for(predicate, seconds: float = 30.0) -> bool:
    deadline = time.monotonic() + seconds
    while not predicate():
        if time.monotonic() > deadline:
            return False
        time.sleep(0.2)
    return True


# --- the package manager ---------------------------------------------------------------------

def file_of(folder: Path, name: str) -> str:
    """The one package file of `name` in `folder`."""
    pattern = f"{name}-[0-9]*.rpm" if RPM else f"{name}_*.deb"
    found = [str(p) for p in folder.glob(pattern) if not p.name.endswith(".src.rpm")]
    if len(found) != 1:
        raise RuntimeError(f"{folder}: expected one {pattern}, found {found}")
    return found[0]


def install(*files: str) -> None:
    if shutil.which("dnf"):
        run("dnf", "install", "--assumeyes", "--setopt=install_weak_deps=False",
            "--setopt=localpkg_gpgcheck=False", *files)
    elif shutil.which("zypper"):
        run("zypper", "--non-interactive", "--no-gpg-checks", "install", "--no-recommends",
            "--allow-unsigned-rpm", *files)
    else:
        run("apt-get", "update")
        run("apt-get", "install", "--yes", "--no-install-recommends", *files)


def remove() -> None:
    if shutil.which("dnf"):
        run("dnf", "remove", "--assumeyes", *NAMES)
    elif shutil.which("zypper"):
        run("zypper", "--non-interactive", "remove", *NAMES)
    else:
        run("apt-get", "purge", "--yes", *NAMES)


def installed() -> list[str]:
    command = ("rpm", "-qa", "--queryformat", "%{NAME} %{VERSION}-%{RELEASE}\\n") if RPM else (
        "dpkg-query", "--show", "--showformat", "${Package} ${Version}\\n")
    return sorted(run(*command).stdout.splitlines())


def package_files(name: str) -> list[str]:
    return run(*(("rpm", "-ql", name) if RPM else ("dpkg", "-L", name))).stdout.splitlines()


def unchanged(name: str) -> str:
    """What the package manager says about files that differ from the package's; empty is good.
    Documentation is left out: container images do not install it."""
    if RPM:
        lines = run("rpm", "--verify", "--nodocs", name, check_status=False).stdout.splitlines()
    else:
        lines = run("dpkg", "--verify", name, check_status=False).stdout.splitlines()
        lines = [line for line in lines if "/usr/share/doc/" not in line
                 and "/usr/share/man/" not in line]
    return "; ".join(lines)


# --- the daemon ------------------------------------------------------------------------------

def show(*names: str) -> dict[str, str]:
    lines = as_user("systemctl", "--user", "show", UNIT,
                    *[f"--property={name}" for name in names]).stdout.splitlines()
    return dict(line.split("=", 1) for line in lines if "=" in line)


def on_bus(name: str) -> subprocess.CompletedProcess:
    """A property of the daemon."""
    return as_user("busctl", "--user", "--no-pager", "get-property", NAME, OBJECT,
                   f"{NAME}1", name)


def version_on_bus() -> subprocess.CompletedProcess:
    return on_bus("Version")


def install_kind() -> str:
    """The package the daemon has to say that it came in."""
    if not RPM:
        return "deb"
    return "rpm_dnf" if shutil.which("dnf") else "rpm_zypper"


def daemon_program() -> tuple[str, str]:
    """The main process of the unit and the file it runs (" (deleted)" after a replacement)."""
    pid = show("MainPID").get("MainPID", "0")
    if pid == "0":
        return pid, ""
    try:
        return pid, os.readlink(f"/proc/{pid}/exe")
    except OSError as error:
        return pid, str(error)


def running_daemons() -> list[str]:
    return run("pgrep", "-x", "asya-drived", check_status=False).stdout.split()


def digests(folder: Path) -> dict[str, str]:
    return {str(p.relative_to(folder)): hashlib.sha256(p.read_bytes()).hexdigest()
            for p in sorted(folder.rglob("*")) if p.is_file() and not p.is_symlink()}


def state_files(folder: Path) -> dict[str, str]:
    """`digests` of the daemon's folder. What it last heard about starting at login is its own note,
    which it renews at every start: that part of its settings is left out."""
    found = digests(folder)
    settings = folder / "settings.json"
    if settings.is_file():
        kept = json.loads(settings.read_text())
        kept.pop("login", None)
        found["settings.json"] = json.dumps(kept, sort_keys=True)
    return found


def lost(before: dict[str, str], now: dict[str, str]) -> str:
    """The files of `before` that are gone or changed. The daemon may have made others since."""
    return ", ".join(name for name, content in before.items() if now.get(name) != content)


def make_users_files(home: Path, uid: int, gid: int) -> None:
    """Makes USERS_FILES in `home`, and an empty folder and a link in the sync folder, all owned
    by the user."""
    made = []
    for name, content in USERS_FILES.items():
        path = home / name
        missing = [folder for folder in path.parents if not folder.exists()]
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content)
        path.chmod(0o640)
        made += [*missing, path]
    empty, link = home / "OneDrive/Empty", home / "OneDrive/latest"
    empty.mkdir()
    link.symlink_to("Documents/notes.txt")
    for path in [*made, empty, link]:
        os.chown(path, uid, gid, follow_symlinks=False)


def users_files(home: Path) -> dict[str, tuple]:
    """Everything in USERS_FOLDERS with all that a package could change: kind and permissions,
    owner, when it was written (of a folder: when something in it came or went), content."""
    found: dict[str, tuple] = {}
    for name in USERS_FOLDERS:
        folder = home / name
        for path in [folder, *sorted(folder.rglob("*"))]:
            try:
                about = path.lstat()
            except FileNotFoundError:
                continue  # The folder itself is gone: it is missing from what is returned.
            content = None
            if stat.S_ISLNK(about.st_mode):
                content = os.readlink(path)
            elif stat.S_ISREG(about.st_mode):
                content = hashlib.sha256(path.read_bytes()).hexdigest()
            found[str(path.relative_to(home))] = (
                stat.filemode(about.st_mode), about.st_uid, about.st_gid, about.st_mtime_ns,
                content)
    return found


def differences(before: dict[str, tuple], after: dict[str, tuple]) -> str:
    """The paths that came, went or changed; empty when nothing did."""
    return ", ".join(sorted(path for path in before.keys() | after.keys()
                            if before.get(path) != after.get(path)))


def prepare_screen(on: str | None) -> None:
    """What a visible window needs besides its package: a desktop it can reach as the test user,
    and on Debian and Ubuntu Qt's Wayland plugin, which the package only recommends (a hidden
    window never loads it, and `install` leaves recommended packages out)."""
    if on is None:
        return
    reached = as_user(sys.executable, "-I", "-c",
                      f"import sys; sys.path.insert(0, {str(Path(__file__).resolve().parent)!r});"
                      " import screen; screen.check_reachable(sys.argv[1])", on)
    if reached.returncode != 0:
        raise screen.ScreenError((reached.stderr.strip().splitlines() or ["no answer"])[-1])
    if shutil.which("apt-get"):
        run("apt-get", "install", "--yes", "--no-install-recommends", "qt6-wayland")


def window_accepts_the_daemon(on: str | None) -> None:
    prepare_screen(on)
    log = Path("/tmp/window.log")
    with open(log, "w") as stream:
        window = subprocess.Popen(
            user_command("/usr/bin/asya-drive", **screen.window_environment(on),
                         ASYA_DRIVE_LOG="info,asya_drive=debug"),
            stdout=stream, stderr=subprocess.STDOUT)
    try:
        passed = re.compile(r'passed the check.*verification="SystemdUnit"')
        wait_for(lambda: passed.search(log.read_text(errors="replace")) is not None
                 or window.poll() is not None)
        time.sleep(2)  # Time for the page behind it to load, and to complain if it cannot.
        text = log.read_text(errors="replace")
        check("the window accepts the daemon as the real service",
              passed.search(text) is not None and "NotOurs(" not in text)
        broken = [line for line in text.splitlines() if re.search(
            r"is not installed|module .* not found|Cannot load library|unavailable$", line)]
        check("the window runs and misses no QML module", window.poll() is None and not broken,
              "; ".join(broken) or f"exit status {window.poll()}")
    finally:
        window.terminate()
        window.wait(20)
        if FAILED:
            print(log.read_text(errors="replace"))


def main() -> int:
    if not Path("/run/.containerenv").exists() or os.environ.get("ASYA_DRIVE_PACKAGE_TESTS") != "1":
        print("installed_checks.py: refusing to run outside its container (packaging/run.sh)",
              file=sys.stderr)
        return 2
    version = os.environ["ASYA_DRIVE_VERSION"]
    on = screen.desktop()

    make_users_files(HOME, UID, HOME.stat().st_gid)
    users = users_files(HOME)

    def users_files_stay(when: str) -> None:
        changed = differences(users, users_files(HOME))
        check(f"{when} leaves the sync folder and the settings as they were", not changed, changed)

    before = installed()
    install(file_of(PACKAGES, "asya-drive-daemon"), file_of(PACKAGES, "asya-drive-cli"))
    qt = [line for line in installed() if re.search(r"qt[56]", line, re.IGNORECASE)]
    check("the daemon's and the command line's packages bring no Qt", not qt, ", ".join(qt))
    install(file_of(PACKAGES, "asya-drive"))
    for name in NAMES:
        differing = unchanged(name)
        check(f"{name}: its files are as packaged", not differing, differing)
    enabled = run("systemctl", "--global", "is-enabled", UNIT, check_status=False).stdout.strip()
    check("installing enables the unit for nobody", enabled == "disabled", enabled)

    users_files_stay("installing")

    # A user manager that logind keeps, as for a user who is logged in.
    run("loginctl", "enable-linger", "tester")
    if not wait_for((RUNTIME / "bus").exists, 60):
        raise RuntimeError("the user's session bus did not start")
    check("no daemon runs before anything asks for it", not running_daemons())
    answer = version_on_bus()
    check("a call on the bus starts the daemon, which answers its version",
          answer.returncode == 0 and answer.stdout.strip() == f's "{version}"',
          (answer.stdout or answer.stderr).strip())
    answer = on_bus("InstallKind")
    check("the daemon knows which package it came in",
          answer.stdout.strip() == f's "{install_kind()}"', (answer.stdout or answer.stderr).strip())
    unit = show("ActiveState", "FragmentPath", "DropInPaths")
    # Fedora ships a drop-in for every user service (service.d); one for ours would be a change.
    drop_ins = unit.get("DropInPaths", "").split()
    check("it runs as the installed unit",
          unit.get("ActiveState") == "active" and unit.get("FragmentPath") == UNIT_FILE
          and all(path.startswith("/usr/lib/systemd/user/service.d/") for path in drop_ins),
          str(unit))
    pid, program = daemon_program()
    check("it is the installed program", program == "/usr/bin/asya-drived", program)
    window_accepts_the_daemon(on)
    listed = as_user("/usr/bin/asya-drive-cli", "accounts")
    check("the command line accepts the daemon and lists the accounts (none)",
          listed.returncode == 0 and "No accounts yet" in listed.stderr,
          f"exit status {listed.returncode}: {(listed.stdout + listed.stderr).strip()}")

    enable = as_user("systemctl", "--user", "enable", UNIT)
    check("the user can turn on start at login", enable.returncode == 0, enable.stderr.strip())
    check("the daemon keeps its state in the user's folder", STATE.is_dir(), str(STATE))
    # A stand-in for what a user has there: the packages may never touch this folder.
    (STATE / "packaging-test").write_text("kept\n")
    state = state_files(STATE)

    install(*[file_of(PACKAGES / "upgrade", name) for name in NAMES])
    check("the upgrade is installed", any(
        re.match(r"asya-drive-daemon .*-2", line) for line in installed()))
    restarted = wait_for(lambda: daemon_program()[0] not in ("0", pid)
                         and daemon_program()[1] == "/usr/bin/asya-drived")
    check("the upgrade restarts the running daemon from the new file", restarted,
          f"before {pid}, now {daemon_program()}")
    enabled = as_user("systemctl", "--user", "is-enabled", UNIT).stdout.strip()
    check("start at login survives the upgrade", enabled == "enabled", enabled)
    answer = version_on_bus()
    check("the daemon answers after the upgrade", answer.returncode == 0,
          (answer.stdout or answer.stderr).strip())
    changed = lost(state, state_files(STATE))
    check("the upgrade leaves the user's files as they were", not changed, changed)
    users_files_stay("the upgrade")

    listed = {path for name in NAMES for path in package_files(name)
              if not Path(path).is_dir() or "asya-drive" in path}
    remove()
    check("removal stops the running daemon", wait_for(lambda: not running_daemons(), 15),
          " ".join(running_daemons()))
    left = sorted(path for path in listed if Path(path).exists() or Path(path).is_symlink())
    strays = run("find", "/usr", "/etc", "/var", "-xdev", "(", "-iname", "*asya-drive*", "-o",
                 "-iname", "*AsyaDrive*", ")", "-not", "-path", "/var/cache/*", "-not", "-path",
                 "/var/log/*").stdout.splitlines()
    check("removal removes every file of the packages", not left and not strays,
          ", ".join(left + strays))
    changed = lost(state, state_files(STATE))
    check("removal leaves the user's files", not changed, changed)
    users_files_stay("removal")
    gone = version_on_bus()
    check("after removal nothing answers on the bus", gone.returncode != 0, gone.stderr.strip())
    failed = as_user("systemctl", "--user", "--failed", "--no-legend", "--plain").stdout
    check("no failed unit is left behind", "asya-drive" not in failed, failed.strip())
    # By name: an installation may bring newer versions of what was there.
    removed = sorted({line.split()[0] for line in before}
                     - {line.split()[0] for line in installed()})
    check("nothing that was there before is gone", not removed, ", ".join(removed))

    # Each user's own choice outlives the packages, on and off.
    again = [file_of(PACKAGES / "upgrade", name) for name in NAMES]
    for turned, command in (("enabled", "enable"), ("disabled", "disable")):
        if command == "disable":
            changed_it = as_user("systemctl", "--user", command, UNIT)
            check("the user can turn off start at login", changed_it.returncode == 0,
                  changed_it.stderr.strip())
            remove()
        install(*again)
        as_user("systemctl", "--user", "daemon-reload")
        now = as_user("systemctl", "--user", "is-enabled", UNIT).stdout.strip()
        check(f"start at login is {turned} again after removing and installing", now == turned, now)
        everybody = run("systemctl", "--global", "is-enabled", UNIT, check_status=False)
        check("and installing again enables it for nobody else",
              everybody.stdout.strip() == "disabled", everybody.stdout.strip())
    print(f"{len(FAILED)} failed" if FAILED else "every check passed")
    return 1 if FAILED else 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (RuntimeError, OSError) as error:
        print(f"installed_checks.py: {error}", file=sys.stderr)
        sys.exit(2)
