#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Checks the installed Flatpak, as the user it is installed for, in the container of
flatpak.Containerfile (containers/build-flatpak.sh runs it): the permissions are exactly
ARCHITECTURE §9's, the exported files are right, both programs run in the sandbox, and the
session bus starts the daemon in its sandbox. Then the handshake (ARCHITECTURE §4, "The Flatpak
handshake"), through the real xdg-dbus-proxy, which no other test has: the window and the command line,
each in a sandbox of its own, accept the daemon and are answered by it; a second start hands over to
the window that is open; and a program that is not in the sandbox is refused.

The window is hidden or shown on the desktop, as screen.py says.

Usage: flatpak_checks.py VERSION. Exit status: 0 every check passed, 1 a check failed, 2 the
screen asked for cannot be had.
"""

from __future__ import annotations

import configparser
import os
import re
import subprocess
import sys
import tempfile
import time
from pathlib import Path

# The folder run.sh mounts read-only; `python3 -I` leaves it out.
sys.path.insert(0, str(Path(__file__).resolve().parent))
import screen  # noqa: E402

APP_ID = "io.github.dogusp.AsyaDrive"
# What KDE's runtime lets every app talk to.
RUNTIME_NAMES = ("com.canonical.AppMenu.Registrar", "org.kde.kconfig.notify",
                 "org.kde.KGlobalSettings")
EXPORTS = Path.home() / ".local/share/flatpak/exports/share"
PERMISSIONS = {
    ("Context", "shared"): {"network", "ipc"},
    ("Context", "sockets"): {"wayland", "fallback-x11"},
    ("Context", "devices"): {"dri"},
    ("Context", "filesystems"): {"home"},
    ("Session Bus Policy", "org.freedesktop.secrets"): {"talk"},
    ("Session Bus Policy", "org.kde.StatusNotifierWatcher"): {"talk"},
    ("System Bus Policy", "org.freedesktop.login1"): {"talk"},
}
FAILED: list[str] = []
# What the window logs once the daemon proved itself.
ACCEPTED = r'passed the check.*verification="?Handshake'


def check(name: str, passed: bool, detail: str = "") -> None:
    print(f"{'PASS' if passed else 'FAIL'}  {name}" + (f"  ({detail})" if detail else ""),
          flush=True)
    if not passed:
        FAILED.append(name)


def run(*command: str) -> subprocess.CompletedProcess:
    return subprocess.run(command, capture_output=True, text=True, timeout=120)


def permissions() -> dict[tuple[str, str], set[str]]:
    parser = configparser.ConfigParser(delimiters=("=",))
    parser.optionxform = str  # type: ignore[assignment,method-assign]
    parser.read_string(run("flatpak", "info", "--user", "--show-permissions", APP_ID).stdout)
    given = {(section, key): {item for item in value.split(";") if item}
             for section in parser.sections() for key, value in parser[section].items()}
    # The KDE runtime's own defaults, in every app built on it: features, reading one file that
    # --filesystem=home gives anyway, and three names on the session bus. Flathub's linter does not let
    # a manifest take names back, so they are named here and nothing more is let through.
    given.pop(("Context", "features"), None)
    given.get(("Context", "filesystems"), set()).discard("xdg-config/kdeglobals:ro")
    for name in RUNTIME_NAMES:
        if given.get(("Session Bus Policy", name)) == {"talk"}:
            del given["Session Bus Policy", name]
    return given


def window_command(on: str | None) -> tuple[list[str], dict[str, str]]:
    """The command that runs the window, and what it adds to its environment. The display is told
    to `flatpak run` itself, which gives the sandbox that socket under a name of its own; only
    Qt's platform is passed on."""
    environment = screen.window_environment(on)
    platform = environment.pop("QT_QPA_PLATFORM")
    return (["flatpak", "run", "--user", f"--env=QT_QPA_PLATFORM={platform}",
             "--env=ASYA_DRIVE_LOG=info,asya_drive=debug", APP_ID], environment)


def wait_for(log: Path, pattern: str, seconds: float) -> bool:
    """Whether the file has a line with `pattern` before the time is over. It is opened anew: the
    window writes through the other handle, and shares its position."""
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        if re.search(pattern, log.read_text(errors="replace")):
            return True
        time.sleep(0.2)
    return False


def window_log(on: str | None) -> str:
    command, environment = window_command(on)
    with tempfile.NamedTemporaryFile("w+") as log:
        window = subprocess.Popen(command, stdout=log, stderr=subprocess.STDOUT,
                                  env={**os.environ, **environment})
        wait_for(Path(log.name), ACCEPTED, 30)
        running = window.poll() is None
        # A second start finds the open window, which proves that it belongs to this Flatpak.
        second = subprocess.run(command, capture_output=True, text=True, timeout=60,
                                env={**os.environ, **environment})
        check("a second start hands over to the open window and ends",
              second.returncode == 0 and "was asked to show itself" in second.stdout + second.stderr,
              (second.stdout + second.stderr)[-2000:])
        run("flatpak", "kill", APP_ID)
        window.wait(20)
        text = Path(log.name).read_text(errors="replace")
    check("the window runs in the sandbox", running, "" if running else text[-2000:])
    return text


def main(version: str) -> int:
    on = screen.desktop()
    if on is not None:
        screen.check_reachable(on)
    if os.environ.get("ASYA_DRIVE_FLATPAK_BUS") != "1":
        # A session bus that knows the exported services, as the login of a Flatpak user has.
        # Flatpak's own tools need the system's data folders behind it.
        data = f"{EXPORTS}:/usr/local/share:/usr/share"
        return subprocess.run(
            ["dbus-run-session", "--", sys.executable, "-I", __file__, version],
            env={**os.environ, "XDG_DATA_DIRS": data, "ASYA_DRIVE_FLATPAK_BUS": "1"}).returncode

    given = permissions()
    check("the permissions are ARCHITECTURE §9's, no more and no fewer", given == PERMISSIONS,
          "" if given == PERMISSIONS else str(given))
    service = (EXPORTS / f"dbus-1/services/{APP_ID}.Daemon.service")
    text = service.read_text() if service.exists() else ""
    check("the activation file is exported and starts the sandbox",
          f"--command=/app/bin/asya-drived {APP_ID}" in text and "SystemdService" not in text,
          text.replace("\n", " "))
    for name in (f"applications/{APP_ID}.desktop",
                 f"icons/hicolor/scalable/apps/{APP_ID}.svg",
                 *[f"icons/hicolor/symbolic/apps/{APP_ID}{state}-symbolic.svg" for state in (
                     "", "-tray-attention", "-tray-idle", "-tray-paused", "-tray-syncing")]):
        check(f"exported: {name}", (EXPORTS / name).exists())
    answer = run("flatpak", "run", "--user", "--command=asya-drived", APP_ID, "--version")
    check("the daemon runs in the sandbox", version in answer.stdout.split(),
          (answer.stdout + answer.stderr).strip())
    bus = f"{APP_ID}.Daemon"
    answer = run("dbus-send", "--session", "--print-reply", f"--dest={bus}",
                 f"/{bus.replace('.', '/')}", "org.freedesktop.DBus.Properties.Get",
                 f"string:{bus}1", "string:Version")
    check("the session bus starts the daemon in its sandbox, which answers its version",
          f'"{version}"' in answer.stdout, (answer.stdout + answer.stderr).strip())
    answer = run("dbus-send", "--session", "--print-reply", f"--dest={bus}",
                 f"/{bus.replace('.', '/')}", "org.freedesktop.DBus.Properties.Get",
                 f"string:{bus}1", "string:InstallKind")
    check("the daemon knows that it came as a Flatpak",
          '"flatpak"' in answer.stdout, (answer.stdout + answer.stderr).strip())

    # A program outside may see the version, and nothing else.
    answer = run("dbus-send", "--session", "--print-reply", f"--dest={bus}",
                 f"/{bus.replace('.', '/')}", f"{bus}1.ListAccounts")
    check("a caller that is not in the sandbox is refused",
          answer.returncode != 0 and "Error.NotAllowed" in answer.stderr,
          (answer.stdout + answer.stderr).strip())
    key = Path(os.environ["XDG_RUNTIME_DIR"]) / "app" / APP_ID / "handshake-key"
    check("the key is the user's alone", key.is_file() and key.stat().st_mode & 0o777 == 0o600,
          str(key))
    cli = ["flatpak", "run", "--user", "--command=asya-drive-cli", APP_ID]
    for command in (["accounts"], ["settings"]):
        answer = run(*cli, *command)
        check(f"the command line in its own sandbox is answered: {' '.join(command)}",
              answer.returncode == 0, (answer.stdout + answer.stderr).strip())

    # A call that only our own programs may make. The window then starts the daemon again.
    answer = run(*cli, "quit")
    check("the command line can quit the daemon", answer.returncode == 0,
          (answer.stdout + answer.stderr).strip())

    log = window_log(on)
    check("the window accepts the daemon", re.search(ACCEPTED, log) is not None,
          str(sorted(set(re.findall(r"failed the check.*", log)))))
    if FAILED:
        print(log)
    print(f"{len(FAILED)} failed" if FAILED else "every check passed")
    return 1 if FAILED else 0


if __name__ == "__main__":
    try:
        sys.exit(main(*sys.argv[1:]))
    except screen.ScreenError as error:
        print(f"flatpak_checks.py: {error}", file=sys.stderr)
        sys.exit(2)
