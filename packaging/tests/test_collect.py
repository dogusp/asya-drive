# SPDX-License-Identifier: GPL-3.0-or-later
"""Tests of collect.sh: the files of a release come from the folders the package jobs leave."""

import hashlib
import pathlib
import subprocess
import tempfile
import unittest

COLLECT = pathlib.Path(__file__).resolve().parents[1] / "collect.sh"


class Collect(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = pathlib.Path(folder.name)
        self.packages = self.root / "packages"
        self.release = self.root / "release"
        (self.root / "sources").mkdir()
        (self.root / "sources" / "asya-drive-1.0.0.tar.xz").write_text("source")
        (self.root / "sources" / "appimage-zlib.tar.gz").write_text("source of a part")
        # As the jobs leave them: two folders for a Linux system, the files themselves for the others.
        self.job("package-fedora/fedora", "asya-drive-1.fc.rpm", "asya-drive-debuginfo-1.fc.rpm")
        self.job("package-fedora/file-managers-fedora", "asya-drive-dolphin-1.fc.rpm")
        self.job("package-debian13/debian13", "asya-drive_1~debian13.deb", "asya-drive-dbgsym_1.deb", "asya-drive_1.dsc")
        self.job("package-flatpak/flatpak", "asya-drive.flatpak")
        self.job("package-appimage/appimage", "Asya-Drive.AppImage", "Asya-Drive.AppImage.zsync")
        self.job("package-windows", "asya-drive-setup.exe")
        self.job("package-macos", "asya-drive.dmg")

    def job(self, folder, *names):
        folder = self.packages / folder
        folder.mkdir(parents=True)
        for name in names:
            (folder / name).write_text(f"{folder.name} {name}")
        (folder / "SHA256SUMS").write_text("".join(f"{self.sum(folder / name)}  {name}\n" for name in names))

    @staticmethod
    def sum(path):
        return hashlib.sha256(path.read_bytes()).hexdigest()

    def collect(self):
        return subprocess.run(
            [COLLECT, self.packages, self.root / "sources", self.release], capture_output=True, text=True, check=False
        )

    def refused(self, why):
        result = self.collect()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(why, result.stdout + result.stderr)
        self.assertFalse((self.release / "SHA256SUMS").exists())

    def test_packages_of_every_system_are_collected(self):
        result = self.collect()
        self.assertEqual(result.returncode, 0, result.stderr)
        expected = {
            "asya-drive-1.0.0.tar.xz", "asya-drive-1.fc.rpm", "asya-drive-dolphin-1.fc.rpm",
            "asya-drive_1.debian13.deb",  # as GitHub calls it
            "asya-drive-setup.exe", "asya-drive.dmg", "asya-drive.flatpak",
            "Asya-Drive.AppImage", "Asya-Drive.AppImage.zsync", "appimage-zlib.tar.gz",
        }
        self.assertEqual({path.name for path in self.release.iterdir()}, expected | {"SHA256SUMS"})
        lines = (self.release / "SHA256SUMS").read_text().splitlines()
        self.assertEqual({line.split("  ")[1]: line.split("  ")[0] for line in lines},
                         {name: self.sum(self.release / name) for name in expected})

    def test_a_changed_file_is_refused(self):
        (self.packages / "package-fedora/file-managers-fedora/asya-drive-dolphin-1.fc.rpm").write_text("other")
        self.refused("asya-drive-dolphin-1.fc.rpm: FAILED")

    def test_a_missing_file_is_refused(self):
        (self.packages / "package-macos/asya-drive.dmg").unlink()
        self.refused("asya-drive.dmg")

    def test_a_file_without_a_checksum_is_refused(self):
        (self.packages / "package-windows/other.exe").write_text("other")
        self.refused("no checksum for other.exe")

    def test_two_files_of_one_name_are_refused(self):
        self.job("package-opensuse/opensuse", "asya-drive-1.fc.rpm")
        self.refused("two files are called asya-drive-1.fc.rpm")

    def test_two_files_github_would_call_the_same_are_refused(self):
        self.job("package-other", "asya-drive_1.debian13.deb")
        self.refused("two files are called asya-drive_1.debian13.deb")

    def test_nothing_built_is_refused(self):
        self.packages = self.root / "empty"
        self.packages.mkdir()
        self.refused("no SHA256SUMS")


if __name__ == "__main__":
    unittest.main()
