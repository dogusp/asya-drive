#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Checks the AppImage as a user has it, on a distribution that is not the one it was built on: a file in the home folder,
and nothing installed (ARCHITECTURE §9, "The AppImage"). The session bus starts its daemon, the window and the command
line, each in a mount of its own, accept the daemon by the handshake, a program that is not of the AppImage is refused; it
is found again after it was moved, also at login; the daemon is started again after a crash; and it runs unpacked.

The window is hidden or shown on the desktop, as screen.py says. Root starts it in the container of
test-appimage.Containerfile, and it goes on as the user there.

Usage: appimage_checks.py VERSION. Exit status: 0 every check passed, 1 a check failed, 2 the screen asked for cannot be
had.
"""

from __future__ import annotations

import os
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

# The folder run.sh mounts read-only; `python3 -I` leaves it out.
sys.path.insert(0, str(Path(__file__).resolve().parent))
import screen  # noqa: E402

APP_ID = "io.github.dogusp.AsyaDrive"
BUS = f"{APP_ID}.Daemon"
FAILED: list[str] = []
# What the window logs once the daemon proved itself.
ACCEPTED = r'passed the check.*verification="?Handshake'
HOME = Path("/home/tester")
RUNTIME = Path("/run/user/1001")


def check(name: str, passed: bool, detail: str = "") -> None:
    print(f"{'PASS' if passed else 'FAIL'}  {name}" + (f"  ({detail})" if detail and not passed else ""), flush=True)
    if not passed:
        FAILED.append(name)


def run(*command: str | Path, **environment: str) -> subprocess.CompletedProcess:
    return subprocess.run([str(word) for word in command], capture_output=True, text=True, timeout=120,
                          env={**os.environ, **environment}, check=False)


def said(answer: subprocess.CompletedProcess) -> str:
    return (answer.stdout + answer.stderr).strip()[-2000:]


def ask(member: str, *arguments: str) -> subprocess.CompletedProcess:
    """A call to the daemon by a program that is not of the AppImage."""
    return run("dbus-send", "--session", "--print-reply", f"--dest={BUS}", f"/{BUS.replace('.', '/')}", member, *arguments)


def value_of(name: str) -> str:
    return ask("org.freedesktop.DBus.Properties.Get", f"string:{BUS}1", f"string:{name}").stdout


def wait_for(done, seconds: float = 30) -> bool:
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        if done():
            return True
        time.sleep(0.2)
    return False


def daemons() -> dict[int, list[str]]:
    """The processes of the daemon, each with its arguments."""
    found = {}
    for folder in Path("/proc").iterdir():
        try:
            words = (folder / "cmdline").read_text().split("\0")[:-1] if folder.name.isdigit() else []
        except OSError:
            continue  # It ended meanwhile.
        if words and Path(words[0]).name == "asya-drived":
            found[int(folder.name)] = words[1:]
    return found


def quit_daemon(image: Path) -> None:
    answer = run(image, "cli", "quit")
    check("the command line can quit the daemon", answer.returncode == 0, said(answer))
    check("the daemon ends, and what watched it", wait_for(lambda: not daemons()), str(daemons()))
    left = [*(RUNTIME / "dbus-1/services").iterdir(), *(RUNTIME / "asya-drive").glob("program*")]
    check("the bus knows nothing of it any more", not left and "ServiceUnknown" in ask(f"{BUS}1.ListAccounts").stderr, str(left))


def check_window(image: Path, on: str | None) -> None:
    environment = {**screen.window_environment(on), "ASYA_DRIVE_LOG": "info,asya_drive=debug"}
    with tempfile.NamedTemporaryFile("w+") as file:
        log = Path(file.name)
        window = subprocess.Popen([str(image)], stdout=file, stderr=subprocess.STDOUT, env={**os.environ, **environment})
        try:
            check("the window accepts the daemon",
                  wait_for(lambda: re.search(ACCEPTED, log.read_text(errors="replace")) is not None),
                  log.read_text(errors="replace")[-3000:])
            check("the window runs", window.poll() is None, log.read_text(errors="replace")[-3000:])
            second = run(image, **environment)
            check("a second start hands over to the open window and ends",
                  second.returncode == 0 and "was asked to show itself" in second.stdout + second.stderr, said(second))
        finally:
            window.terminate()
            window.wait(30)


def checks(version: str, on: str | None) -> None:
    image = HOME / "Downloads" / "Asya Drive.AppImage"
    image.parent.mkdir()
    shutil.copy(next(Path("/packages").glob("*.AppImage")), image)
    image.chmod(0o755)
    answer = run(image, "cli", "--version")
    check("it starts, and is this version", version in answer.stdout.split(), said(answer))
    check("nothing of it is known to the bus before", "ServiceUnknown" in ask(f"{BUS}1.ListAccounts").stderr)

    answer = run(image, "cli", "accounts")
    check("the command line has the bus start the daemon, and is answered", answer.returncode == 0, said(answer))
    check("the daemon is this version", f'"{version}"' in value_of("Version"), value_of("Version"))
    check("the daemon knows that it is the AppImage's", '"appimage"' in value_of("InstallKind"), value_of("InstallKind"))
    answer = ask(f"{BUS}1.ListAccounts")
    check("a program that is not of the AppImage is refused",
          answer.returncode != 0 and "Error.NotAllowed" in answer.stderr, said(answer))
    own = RUNTIME / "asya-drive"
    check("the key is the user's alone", (own / "handshake-key").stat().st_mode & 0o777 == 0o600
          and own.stat().st_mode & 0o777 == 0o700)

    entry = HOME / ".config/autostart" / f"{BUS}.desktop"
    check("it does not start at login by itself", not entry.exists())
    answer = run(image, "cli", "settings", "start-at-login", "on")
    check("it is in the desktop's list once that is turned on",
          answer.returncode == 0 and f"TryExec={image}\n" in (entry.read_text() if entry.exists() else ""), said(answer))
    quit_daemon(image)

    moved = HOME / "Asya Drive 2.AppImage"
    image.rename(moved)
    answer = run(moved, "cli", "accounts")
    check("it runs from where it was moved to", answer.returncode == 0, said(answer))
    check("the bus starts the moved one", (own / "program").readlink() == moved, str((own / "program").readlink()))
    check("the desktop's list has the moved one", wait_for(lambda: f"TryExec={moved}\n" in entry.read_text()),
          entry.read_text())

    # The one that keeps the user's files; its parent holds nothing and starts it again (daemon/src/watch.rs).
    proper = [pid for pid, words in daemons().items() if "--watched" in words]
    check("the daemon has a parent that watches it", len(proper) == 1 and len(daemons()) == 2, str(daemons()))
    for pid in proper:
        os.kill(pid, signal.SIGKILL)
        wait_for(lambda: pid not in daemons())
    check("it is started again after a crash",
          wait_for(lambda: any("--watched" in words for words in daemons().values())), str(daemons()))
    check("and answers", wait_for(lambda: version in value_of("Version")))

    check_window(moved, on)
    quit_daemon(moved)

    os.chdir(HOME)
    run(moved, "--appimage-extract")
    unpacked = HOME / "squashfs-root/AppRun"
    answer = run(unpacked, "cli", "accounts")
    check("it runs unpacked too, for a computer without FUSE", answer.returncode == 0, said(answer))
    check("the bus starts the unpacked one", (own / "program").readlink() == unpacked, str((own / "program").readlink()))
    quit_daemon(unpacked)


def main(version: str) -> int:
    on = screen.desktop()
    if os.getuid() == 0:
        RUNTIME.mkdir(parents=True, mode=0o700)
        shutil.chown(RUNTIME, 1001, 1001)
        kept = {name: os.environ[name] for name in (screen.SWITCH, screen.DESKTOP_DISPLAY) if name in os.environ}
        return subprocess.run(
            ["setpriv", "--reuid=1001", "--regid=1001", "--init-groups", "dbus-run-session", "--",
             sys.executable, "-I", __file__, version],
            env={"PATH": "/usr/bin:/bin", "HOME": str(HOME), "USER": "tester", "LC_ALL": "C.UTF-8",
                 "XDG_RUNTIME_DIR": str(RUNTIME), **kept}, check=False).returncode
    if on is not None:
        screen.check_reachable(on)
    checks(version, on)
    print(f"{len(FAILED)} failed" if FAILED else "every check passed")
    return 1 if FAILED else 0


if __name__ == "__main__":
    try:
        sys.exit(main(*sys.argv[1:]))
    except screen.ScreenError as error:
        print(f"appimage_checks.py: {error}", file=sys.stderr)
        sys.exit(2)
