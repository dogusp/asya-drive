# SPDX-License-Identifier: GPL-3.0-or-later
"""Tests of how installed_checks.py sees that the user's files are as they were: it must notice
whatever a package could do to them. They need no container and no package.

Run: python3 -I -m unittest discover -s packaging/tests -p 'test_*.py'
"""

import os
import shutil
import sys
import tempfile
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
import installed_checks as checks  # noqa: E402


class UsersFiles(unittest.TestCase):
    def setUp(self) -> None:
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.home = Path(folder.name)
        # As in the container, where the home folder is there and may hold some of it.
        (self.home / ".config").mkdir()
        checks.make_users_files(self.home, os.getuid(), os.getgid())
        self.before = checks.users_files(self.home)

    def changed(self) -> str:
        return checks.differences(self.before, checks.users_files(self.home))

    def test_every_stand_in_is_seen(self):
        for name in (*checks.USERS_FILES, *checks.USERS_FOLDERS, "OneDrive/Empty",
                     "OneDrive/latest"):
            self.assertIn(name, self.before)
        self.assertEqual(self.changed(), "")

    def test_every_kind_of_change_is_noticed(self):
        home = self.home
        note, documents = home / "OneDrive/Documents/notes.txt", home / "OneDrive/Documents"
        settings = home / ".config/asya-drive"

        def same_length_and_time():
            about = note.stat()
            note.write_text("NOTES\n")
            os.utime(note, ns=(about.st_atime_ns, about.st_mtime_ns))

        def another_link():
            (home / "OneDrive/latest").unlink()
            (home / "OneDrive/latest").symlink_to("Documents")

        for name, change, seen in (
                ("content", same_length_and_time, "notes.txt"),
                ("permissions", lambda: note.chmod(0o600), "notes.txt"),
                ("time", lambda: os.utime(note, ns=(0, 0)), "notes.txt"),
                ("a file gone", note.unlink, "notes.txt"),
                ("a file more", (documents / "new").touch, "Documents/new"),
                ("an empty folder gone", (home / "OneDrive/Empty").rmdir, "OneDrive/Empty"),
                ("a link", another_link, "OneDrive/latest"),
                ("the settings gone", lambda: shutil.rmtree(settings), ".config/asya-drive"),
                ("everything gone", lambda: shutil.rmtree(home / "OneDrive"), "OneDrive/Budget")):
            with self.subTest(name):
                change()
                self.assertIn(seen, self.changed())
                self.before = checks.users_files(home)

    def test_what_others_write_in_the_settings_folder_is_not_blamed_on_a_package(self):
        (self.home / ".config/systemd/user").mkdir(parents=True)
        self.assertEqual(self.changed(), "")


if __name__ == "__main__":
    unittest.main()
