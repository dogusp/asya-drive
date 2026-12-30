# SPDX-License-Identifier: GPL-3.0-or-later
"""Checks of what the add-ons install and of rules their sources keep.

Run: python3 -I file-managers/tests/test_files.py
"""

import json
import re
import unittest
import xml.etree.ElementTree as ET
from pathlib import Path

HERE = Path(__file__).resolve().parent.parent
SVG = "{http://www.w3.org/2000/svg}"
SOURCES = [p for folder in ("core", "dolphin", "nautilus")
           for p in sorted((HERE / folder).iterdir()) if p.suffix in (".c", ".h", ".cpp")]


class Icons(unittest.TestCase):
    def test_every_mark_has_its_two_icons(self):
        core = (HERE / "core/asya_drive_files.c").read_text()
        wanted = set(re.findall(r'return "(emblem-asya-drive-[a-z]+)";', core))
        self.assertEqual(len(wanted), 4)
        shipped = {icon.stem for icon in (HERE / "icons").iterdir()}
        self.assertEqual(shipped, wanted | {f"{name}-symbolic" for name in wanted})
        cmake = (HERE / "CMakeLists.txt").read_text()
        listed = re.search(r"^set\(marks ([a-z ]+)\)$", cmake, re.MULTILINE).group(1).split()
        self.assertEqual({f"emblem-asya-drive-{mark}" for mark in listed}, wanted)

    def test_icons_are_plain_shapes(self):
        for icon in sorted((HERE / "icons").iterdir()):
            with self.subTest(icon.name):
                root = ET.parse(icon).getroot()
                self.assertEqual(root.get("viewBox"), "0 0 16 16")
                self.assertEqual({part.tag for part in root}, {f"{SVG}path"})
                self.assertTrue(all(set(part.attrib) <= {"fill", "fill-rule", "d"} for part in root))
                if icon.stem.endswith("-symbolic"):
                    self.assertEqual({part.get("fill") for part in root}, {"#2e3436"})


class Sources(unittest.TestCase):
    def test_no_shell_no_network_and_no_file_is_opened(self):
        refused = re.compile(
            r"\b(system|popen|execvp|execlp|posix_spawnp|socket|fopen|openat|QFile|g_file_read\w*"
            r"|g_file_load\w*|g_file_get_contents|g_spawn\w*|g_app_info\w*)\s*\("
            r"|\b(QProcess|QNetwork\w*|QDesktopServices)\b")
        for source in SOURCES:
            with self.subTest(source.name):
                self.assertIsNone(refused.search(source.read_text()))
        # The list of mounts is the one file that is opened.
        opened = re.findall(r"\bopen\((.*?)\)", "".join(s.read_text() for s in SOURCES))
        self.assertEqual(opened, ["mounts, O_RDONLY | O_CLOEXEC"])

    def test_only_the_reading_threads_ask_the_file_system(self):
        for source in SOURCES:
            asked = source.read_text().count("ad_state_read(")
            expected = {"asya_drive_files.h": 1, "asya_drive_files.c": 1, "reader.cpp": 1,
                        "asya-drive-nautilus.c": 1}.get(source.name, 0)
            self.assertEqual(asked, expected, source.name)

    def test_the_menu_is_for_files_and_folders(self):
        about = json.loads((HERE / "dolphin/actions.json").read_text())
        self.assertEqual(about["KPlugin"]["MimeTypes"],
                         ["application/octet-stream", "inode/directory"])


if __name__ == "__main__":
    unittest.main()
