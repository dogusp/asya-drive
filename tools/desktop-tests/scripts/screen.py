# SPDX-License-Identifier: GPL-3.0-or-later
"""Where the desktop tests show their displays: nowhere, or on the desktop of whoever runs them.

`ASYA_DRIVE_TEST_SCREEN` is the switch (docs/DEVELOPMENT.md, "A visible screen for the tests").
Not set, every display is hidden. `visible`: each is one window on the desktop, reached through its
Wayland socket, the only thing of the session `run.sh` mounts into a container; its path is in
`ASYA_DRIVE_DESKTOP_DISPLAY`. Anything else, or `visible` without that desktop, is an error.

Only a compositor or an X server is told where the desktop is, through its own command line or
environment (`Display`); the tests send their keys over the container's own session bus and to the
display inside, by its own name, so no key can reach the desktop. The systemd checks' windows,
which get no key at all, open on the desktop themselves (`window_environment`).

The scripts run with `python3 -I`, which does not look for modules next to them, so each adds its
folder (mounted read-only) to the path itself. This file needs only Python, so test_screen.py
(next to run.sh) runs it anywhere.
"""

from __future__ import annotations

import os
import socket
from collections.abc import Mapping
from dataclasses import dataclass, field
from pathlib import Path

SWITCH = "ASYA_DRIVE_TEST_SCREEN"
DESKTOP_DISPLAY = "ASYA_DRIVE_DESKTOP_DISPLAY"
# The size of every display, hidden or visible.
WIDTH, HEIGHT = 1280, 800
# The window GNOME Shell's development kit shows its monitor in (package mutter-devkit). Without
# it the Shell only logs a warning and runs on unseen.
GNOME_VIEWER = Path("/usr/libexec/mutter-devkit")


class ScreenError(Exception):
    """The screen asked for cannot be had: the harness cannot run."""


@dataclass
class Display:
    """How to start a display: the command, and what it needs besides the usual environment."""

    command: list[str]
    environment: dict[str, str] = field(default_factory=dict)


def desktop(environment: Mapping[str, str] = os.environ) -> str | None:
    """The desktop's Wayland socket when the displays are to be visible, None when hidden."""
    value = environment.get(SWITCH)
    if value is None:
        return None
    if value != "visible":
        raise ScreenError(f"{SWITCH} is {value!r}: set it to 'visible' to show the displays on "
                          "this desktop, or unset it to keep them hidden")
    path = environment.get(DESKTOP_DISPLAY, "")
    if not path.startswith("/"):
        raise ScreenError(f"{SWITCH}=visible, but {DESKTOP_DISPLAY} names no socket ({path!r}): "
                          "run.sh sets it")
    try:
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as connection:
            connection.connect(path)
    except OSError as error:
        raise ScreenError(f"{SWITCH}=visible: no Wayland desktop answers at {path}: "
                          f"{error}") from error
    return path


def kwin(on: str | None) -> Display:
    """KWin under the wrapper a Plasma session runs it with. The wrapper names KWin's own socket.
    Global shortcuts stay on: Alt+Tab shows the window switcher with the app's icon."""
    where = ["--virtual"] if on is None else ["--wayland-display", on]
    return Display(["kwin_wayland_wrapper", *where, "--width", str(WIDTH), "--height", str(HEIGHT),
                    "--no-lockscreen"])


def gnome_shell(on: str | None, own_display: str) -> Display:
    """GNOME Shell on a virtual monitor; visible, the monitor its development kit makes and shows
    (`--devkit`, which took the place of `--nested`). The Shell itself draws no window on the
    desktop: its viewer does, which inherits WAYLAND_DISPLAY from it."""
    command = ["gnome-shell", "--wayland", "--unsafe-mode", "--wayland-display", own_display]
    if on is None:
        return Display([*command, "--headless", "--virtual-monitor", f"{WIDTH}x{HEIGHT}"])
    return Display(
        [*command, "--devkit", f"--devkit-args=--monitor-size={WIDTH}x{HEIGHT}"],
        # The viewer is a GTK program: it must not start the session's portals before the Shell
        # they belong to runs.
        {"WAYLAND_DISPLAY": on, "GDK_BACKEND": "wayland", "GDK_DEBUG": "no-portals",
         "ADW_DISABLE_PORTAL": "1"})


def x_server(on: str | None, own_display: str) -> Display:
    """An X server: Xvfb, or Xwayland as one window ("rootful"). Never with `-host-grab`, which
    takes the desktop's shortcuts, nor `-enable-ei-portal`, which sends XTEST keys to the desktop
    instead of to this server's own windows."""
    common = ["-nolisten", "tcp", "-noreset"]
    if on is None:
        return Display(["Xvfb", own_display, "-screen", "0", f"{WIDTH}x{HEIGHT}x24", *common])
    return Display(
        # The keymap stays the X server's own, whatever keyboard the desktop has: the checks
        # look their keys up in it. `-shm`: the container has no GPU.
        ["Xwayland", own_display, "-geometry", f"{WIDTH}x{HEIGHT}", "-decorate", "-nokeymap",
         "-shm", *common],
        {"WAYLAND_DISPLAY": on})


def window_environment(on: str | None) -> dict[str, str]:
    """For a window that is started without a display of its own and gets no key or click."""
    if on is None:
        return {"QT_QPA_PLATFORM": "offscreen"}
    return {"QT_QPA_PLATFORM": "wayland", "WAYLAND_DISPLAY": on}
