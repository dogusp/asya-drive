# SPDX-License-Identifier: GPL-3.0-or-later
"""Tests of the package checks' screen (screen.py) and of how the two checks use it. They need no
display, no container and no package.

Run: python3 -I -m unittest discover -s packaging/tests -p 'test_*.py'
"""

import socket
import sys
import tempfile
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
import flatpak_checks  # noqa: E402
import screen  # noqa: E402

DESKTOP = "/opt/asya-drive/display/wayland-0"


class Switch(unittest.TestCase):
    def test_not_set_is_hidden(self):
        self.assertIsNone(screen.desktop({screen.DESKTOP_DISPLAY: DESKTOP}))
        self.assertEqual(screen.window_environment(None), {"QT_QPA_PLATFORM": "offscreen"})

    def test_visible_is_the_desktops_socket(self):
        self.assertEqual(screen.desktop({screen.SWITCH: "visible",
                                         screen.DESKTOP_DISPLAY: DESKTOP}), DESKTOP)
        self.assertEqual(screen.window_environment(DESKTOP),
                         {"QT_QPA_PLATFORM": "wayland", "WAYLAND_DISPLAY": DESKTOP})

    def test_anything_else_is_an_error(self):
        for value in ("", "hidden", "Visible", "1"):
            with self.subTest(value), self.assertRaisesRegex(screen.ScreenError, screen.SWITCH):
                screen.desktop({screen.SWITCH: value, screen.DESKTOP_DISPLAY: DESKTOP})
        for display in ({}, {screen.DESKTOP_DISPLAY: ""}, {screen.DESKTOP_DISPLAY: "wayland-0"}):
            with self.subTest(display), self.assertRaises(screen.ScreenError):
                screen.desktop({screen.SWITCH: "visible", **display})

    def test_a_desktop_that_does_not_answer_is_an_error(self):
        with tempfile.TemporaryDirectory() as folder:
            path = f"{folder}/wayland-0"
            with self.assertRaisesRegex(screen.ScreenError, path):
                screen.check_reachable(path)
            with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as listener:
                listener.bind(path)
                listener.listen()
                screen.check_reachable(path)
            with self.assertRaises(screen.ScreenError):
                screen.check_reachable(path)


class FlatpakWindow(unittest.TestCase):
    def test_the_sandbox_is_told_the_platform_and_flatpak_the_display(self):
        command, environment = flatpak_checks.window_command(None)
        self.assertIn("--env=QT_QPA_PLATFORM=offscreen", command)
        self.assertEqual(environment, {})
        command, environment = flatpak_checks.window_command(DESKTOP)
        self.assertIn("--env=QT_QPA_PLATFORM=wayland", command)
        self.assertEqual(environment, {"WAYLAND_DISPLAY": DESKTOP})
        # A path of this side means nothing in the sandbox.
        self.assertFalse(any(DESKTOP in argument for argument in command))


if __name__ == "__main__":
    unittest.main()
