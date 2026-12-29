# SPDX-License-Identifier: GPL-3.0-or-later
"""Where the package checks show the window: nowhere, or on the desktop of whoever runs them.

`ASYA_DRIVE_TEST_SCREEN` is the switch (docs/DEVELOPMENT.md, "A visible screen for the tests").
Not set, the window is hidden (Qt's `offscreen`). `visible`: it opens on the desktop, reached through
its Wayland socket, whose path in the container is in `ASYA_DRIVE_DESKTOP_DISPLAY`. Anything else, or
`visible` without that desktop, is an error, never a hidden run. No check sends the window a key or
a click.

The checks run with `python3 -I`, which does not look for modules next to them, so each adds its
folder (mounted read-only) to the path itself. tools/desktop-tests/scripts/screen.py is the same
switch for the desktop tests; the two run in containers that share no folder.
"""

from __future__ import annotations

import os
import socket
from collections.abc import Mapping

SWITCH = "ASYA_DRIVE_TEST_SCREEN"
DESKTOP_DISPLAY = "ASYA_DRIVE_DESKTOP_DISPLAY"


class ScreenError(RuntimeError):
    """The screen asked for cannot be had: the checks cannot run."""


def desktop(environment: Mapping[str, str] = os.environ) -> str | None:
    """The desktop's Wayland socket when the window is to be visible, None when hidden."""
    value = environment.get(SWITCH)
    if value is None:
        return None
    if value != "visible":
        raise ScreenError(f"{SWITCH} is {value!r}: set it to 'visible' to show the window on this "
                          "desktop, or unset it to keep it hidden")
    path = environment.get(DESKTOP_DISPLAY, "")
    if not path.startswith("/"):
        raise ScreenError(f"{SWITCH}=visible, but {DESKTOP_DISPLAY} names no socket ({path!r}): "
                          "packaging/run.sh sets it")
    return path


def check_reachable(path: str) -> None:
    """Fails unless a desktop answers at `path`, asked as the user the window runs as."""
    try:
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as connection:
            connection.connect(path)
    except OSError as error:
        raise ScreenError(f"{SWITCH}=visible: no Wayland desktop answers at {path}: "
                          f"{error}") from error


def window_environment(on: str | None) -> dict[str, str]:
    """What tells the window's Qt where to open."""
    if on is None:
        return {"QT_QPA_PLATFORM": "offscreen"}
    return {"QT_QPA_PLATFORM": "wayland", "WAYLAND_DISPLAY": on}
