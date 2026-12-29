# SPDX-License-Identifier: GPL-3.0-or-later
"""Tests of the desktop tests' screen: scripts/screen.py, and how run.sh reads the switch. They need
no display, no container and no podman.

Run: python3 -I -m unittest discover -s tools/desktop-tests -p 'test_*.py'
"""

import os
import socket
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.dont_write_bytecode = True
sys.path.insert(0, str(HERE / "scripts"))
import screen  # noqa: E402

DESKTOP = "/opt/asya-drive/display/wayland-0"


class Listening:
    """A socket somebody listens on, as a compositor does."""

    def __enter__(self) -> str:
        self.folder = tempfile.TemporaryDirectory()
        self.path = f"{self.folder.name}/wayland-0"
        self.socket = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.socket.bind(self.path)
        self.socket.listen()
        return self.path

    def __exit__(self, *_) -> None:
        self.socket.close()
        self.folder.cleanup()


class Switch(unittest.TestCase):
    def test_not_set_is_hidden_whatever_else_is_there(self):
        self.assertIsNone(screen.desktop({}))
        self.assertIsNone(screen.desktop({screen.DESKTOP_DISPLAY: DESKTOP,
                                          "WAYLAND_DISPLAY": "wayland-0"}))

    def test_visible_is_the_desktops_socket(self):
        with Listening() as path:
            self.assertEqual(screen.desktop({screen.SWITCH: "visible",
                                             screen.DESKTOP_DISPLAY: path}), path)

    def test_any_other_value_is_an_error(self):
        with Listening() as path:
            for value in ("", "Visible", "visible ", "hidden", "offscreen", "1"):
                with self.subTest(value), self.assertRaisesRegex(screen.ScreenError,
                                                                 screen.SWITCH):
                    screen.desktop({screen.SWITCH: value, screen.DESKTOP_DISPLAY: path})

    def test_visible_without_a_desktop_is_an_error(self):
        with tempfile.TemporaryDirectory() as folder:
            dead = f"{folder}/wayland-0"
            with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as gone:
                gone.bind(dead)
            for display in (None, "", "wayland-0", f"{folder}/missing", dead):
                environment = {screen.SWITCH: "visible"}
                if display is not None:
                    environment[screen.DESKTOP_DISPLAY] = display
                with self.subTest(display), self.assertRaises(screen.ScreenError):
                    screen.desktop(environment)


class Displays(unittest.TestCase):
    def test_kwin(self):
        self.assertEqual(screen.kwin(None).command,
                         ["kwin_wayland_wrapper", "--virtual", "--width", "1280", "--height",
                          "800", "--no-lockscreen"])
        shown = screen.kwin(DESKTOP)
        self.assertNotIn("--virtual", shown.command)
        self.assertEqual(shown.command[1:3], ["--wayland-display", DESKTOP])
        # Told by its command line alone: its programs' environment never names the desktop.
        self.assertEqual(shown.environment, {})

    def test_gnome_shell(self):
        hidden = screen.gnome_shell(None, "wayland-0")
        self.assertEqual(set(hidden.command),
                         {"gnome-shell", "--headless", "--wayland", "--unsafe-mode",
                          "--virtual-monitor", "1280x800", "--wayland-display", "wayland-0"})
        self.assertEqual(hidden.environment, {})
        shown = screen.gnome_shell(DESKTOP, "wayland-0")
        # With --headless too, the Shell would start no viewer; with a virtual monitor of its
        # own it would have one more than the viewer shows.
        self.assertNotIn("--headless", shown.command)
        self.assertNotIn("--virtual-monitor", shown.command)
        self.assertIn("--devkit", shown.command)
        self.assertIn("--devkit-args=--monitor-size=1280x800", shown.command)
        # Its own display keeps its name; the viewer inherits the desktop's.
        at = shown.command.index("--wayland-display")
        self.assertEqual(shown.command[at + 1], "wayland-0")
        self.assertEqual(shown.environment["WAYLAND_DISPLAY"], DESKTOP)

    def test_x_server(self):
        hidden = screen.x_server(None, ":1")
        self.assertEqual(hidden.command,
                         ["Xvfb", ":1", "-screen", "0", "1280x800x24", "-nolisten", "tcp",
                          "-noreset"])
        self.assertEqual(hidden.environment, {})
        shown = screen.x_server(DESKTOP, ":1")
        self.assertEqual(shown.command[:4], ["Xwayland", ":1", "-geometry", "1280x800"])
        self.assertEqual(shown.environment, {"WAYLAND_DISPLAY": DESKTOP})

    def test_no_key_leaves_the_x_server(self):
        # The first would send XTEST's keys to the desktop, the second take its shortcuts.
        for server in (screen.x_server(None, ":1"), screen.x_server(DESKTOP, ":1")):
            for option in ("-enable-ei-portal", "-host-grab", "-rootless"):
                self.assertNotIn(option, server.command)

    def test_a_window_of_its_own(self):
        self.assertEqual(screen.window_environment(None), {"QT_QPA_PLATFORM": "offscreen"})
        self.assertEqual(screen.window_environment(DESKTOP),
                         {"QT_QPA_PLATFORM": "wayland", "WAYLAND_DISPLAY": DESKTOP})


class RunScript(unittest.TestCase):
    """run.sh judges the switch before it looks for binaries or starts anything: `--bin` is an empty
    folder, so where the switch is fine it stops at the missing binaries."""

    def run_with(self, **environment: str) -> subprocess.CompletedProcess:
        with tempfile.TemporaryDirectory() as empty:
            return subprocess.run(
                ["bash", str(HERE / "run.sh"), "--bin", empty], capture_output=True, text=True,
                env={"PATH": os.environ["PATH"], **environment}, check=False)

    def refused(self, says: str, **environment: str) -> None:
        result = self.run_with(**environment)
        self.assertEqual(result.returncode, 2, result.stderr)
        self.assertIn(says, result.stderr)
        self.assertNotIn("build it first", result.stderr)

    def accepted(self, **environment: str) -> None:
        result = self.run_with(**environment)
        self.assertEqual(result.returncode, 2, result.stderr)
        self.assertIn("build it first", result.stderr)

    def test_an_unknown_value_is_refused(self):
        for value in ("", "hidden", "Visible"):
            with self.subTest(value):
                self.refused(f"ASYA_DRIVE_TEST_SCREEN is '{value}'", ASYA_DRIVE_TEST_SCREEN=value)

    def test_visible_without_a_desktop_is_refused(self):
        self.refused("WAYLAND_DISPLAY is not set", ASYA_DRIVE_TEST_SCREEN="visible")
        self.refused("XDG_RUNTIME_DIR", ASYA_DRIVE_TEST_SCREEN="visible",
                     WAYLAND_DISPLAY="wayland-0")
        with tempfile.TemporaryDirectory() as folder:
            self.refused(f"no Wayland socket at {folder}/wayland-0",
                         ASYA_DRIVE_TEST_SCREEN="visible", WAYLAND_DISPLAY="wayland-0",
                         XDG_RUNTIME_DIR=folder)

    def test_hidden_and_a_desktop_are_accepted(self):
        self.accepted()
        with Listening() as path:
            self.accepted(ASYA_DRIVE_TEST_SCREEN="visible", WAYLAND_DISPLAY=path)
            self.accepted(ASYA_DRIVE_TEST_SCREEN="visible", WAYLAND_DISPLAY="wayland-0",
                          XDG_RUNTIME_DIR=str(Path(path).parent))


if __name__ == "__main__":
    unittest.main()
