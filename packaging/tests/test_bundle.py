# SPDX-License-Identifier: GPL-3.0-or-later
"""Tests of what the packages for Windows and macOS are made with, as far as it needs neither system."""

import hashlib
import importlib.util
import io
import plistlib
import re
import struct
import subprocess
import sys
import tarfile
import tempfile
import unittest
import xml.etree.ElementTree as ElementTree
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
PACKAGING = ROOT / "packaging"


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module  # dataclasses look themselves up there
    spec.loader.exec_module(module)
    return module


bundle = load("bundle", PACKAGING / "bundle.py")
generate = load("generate", PACKAGING / "licenses" / "generate.py")
convert = load("convert", PACKAGING / "icons" / "convert.py")


def read(name):
    return (ROOT / name).read_text(encoding="utf-8")


class Version(unittest.TestCase):
    CHANGELOG = "## [Unreleased]\n\n## [1.2.0] - 2027-02-14\n\n- a\n"

    def test_a_release_has_its_day(self):
        self.assertEqual(bundle.version_values('version = "1.2.0"\n', self.CHANGELOG),
                         {"version": "1.2.0", "numbers": "1.2.0", "released": "2027-02-14"})

    def test_a_development_version_has_none(self):
        self.assertEqual(bundle.version_values('version = "1.3.0-dev"\n', self.CHANGELOG),
                         {"version": "1.3.0-dev", "numbers": "1.3.0", "released": ""})

    def test_a_release_without_a_day_is_refused(self):
        for cargo in ('version = "1.3.0"\n', 'version = "1x2.0"\n', ""):
            with self.subTest(cargo=cargo), self.assertRaises(bundle.BundleError):
                bundle.version_values(cargo, self.CHANGELOG)

    def test_the_project_has_one(self):
        self.assertIn("version", bundle.version_values(read("Cargo.toml"), read("CHANGELOG.md")))


class Licences(unittest.TestCase):
    LIST = ("PackageLicenseConcluded: LicenseRef-Qt-Commercial OR (LGPL-3.0-only AND MIT)\n"
            "PackageLicenseDeclared: NOASSERTION\n"
            "LicenseID: LicenseRef-Qt-Commercial\n")

    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        self.qt = self.root / "qt"
        (self.qt / "sbom").mkdir(parents=True)
        (self.qt / "sbom" / "qtbase.spdx").write_text(self.LIST)
        (self.qt / "sbom" / "qtbase.source.spdx").write_text("PackageLicenseDeclared: Nobody-1.0\n")
        self.sources = self.root / "sources"
        self.sources.mkdir()
        self.project = self.root / "project"
        (self.project / "packaging" / "windows").mkdir(parents=True)
        (self.project / "LICENSE").write_text("GPL")
        (self.project / "ADDITIONAL-PERMISSION").write_text("section 7")
        (self.project / "THIRD-PARTY-LICENSES").write_text(generate.HEADER)
        (self.project / "packaging" / "windows" / "SOURCES.txt").write_text("sources")

    def archive(self, *names):
        with tarfile.open(self.sources / "qtbase.tar.xz", "w:xz") as archive:
            for name in names:
                member = tarfile.TarInfo(name)
                member.size = len(name)
                archive.addfile(member, io.BytesIO(name.encode()))

    def fill(self):
        folder = self.root / "licences"
        bundle.licences(self.project, "windows", self.qt, self.sources, folder)
        return folder

    def test_each_part_of_qt_has_its_text(self):
        self.archive("qtbase/LICENSES/MIT.txt", "qtbase/LICENSES/LGPL-3.0-only.txt", "qtbase/LICENSES/GPL-3.0-only.txt",
                     "qtbase/LICENSES/Unused.txt", "qtbase/src/LICENSES/MIT.txt")
        folder = self.fill()
        self.assertEqual({path.relative_to(folder).as_posix() for path in folder.rglob("*") if path.is_file()},
                         {"LICENSE.txt", "ADDITIONAL-PERMISSION.txt", "THIRD-PARTY-LICENSES.txt", "SOURCES.txt", "Qt/MIT.txt", "Qt/LGPL-3.0-only.txt",
                          "Qt/GPL-3.0-only.txt", "Qt/parts/qtbase.spdx"})
        self.assertEqual((folder / "Qt" / "MIT.txt").read_text(), "qtbase/LICENSES/MIT.txt")

    def test_notices_for_linux_alone_stop_the_build(self):
        (self.project / "THIRD-PARTY-LICENSES").write_text("Qt is not part of this file.\n")
        with self.assertRaisesRegex(bundle.BundleError, "generate.py"):
            self.fill()
        self.assertFalse((self.root / "licences").exists())

    def test_a_missing_text_stops_the_build(self):
        self.archive("qtbase/LICENSES/LGPL-3.0-only.txt", "qtbase/LICENSES/GPL-3.0-only.txt")
        with self.assertRaisesRegex(bundle.BundleError, "MIT"):
            self.fill()

    PART = ("\nPackageName: Gui_xsvg\nPackageLicenseConcluded: HPND-sell-variant\nPackageComment: <text>\n"
            "     /src_dir/qtbase/src/gui/util/qt_attribution.json\n    License file: ../LICENSE.XSVG.txt\n</text>\n")
    ALL = ("qtbase-6/LICENSES/MIT.txt", "qtbase-6/LICENSES/LGPL-3.0-only.txt", "qtbase-6/LICENSES/GPL-3.0-only.txt")

    def test_a_part_brings_its_own_notice(self):
        (self.qt / "sbom" / "qtbase.spdx").write_text(self.LIST + self.PART)
        self.archive(*self.ALL, "qtbase-6/src/gui/LICENSE.XSVG.txt")
        folder = self.fill()
        self.assertEqual((folder / "Qt" / "parts" / "Gui_xsvg.txt").read_text(), "qtbase-6/src/gui/LICENSE.XSVG.txt")
        self.assertFalse((folder / "Qt" / "HPND-sell-variant.txt").exists())

    def test_every_part_under_a_licence_without_a_text_has_to_bring_one(self):
        self.archive(*self.ALL, "qtbase-6/src/gui/LICENSE.XSVG.txt")
        for other in (self.PART.replace("XSVG", "X"), "\nPackageName: Core\nPackageLicenseDeclared: HPND-sell-variant\n"):
            (self.qt / "sbom" / "qtbase.spdx").write_text(self.LIST + self.PART + other)
            with self.subTest(other=other), self.assertRaisesRegex(bundle.BundleError, "HPND-sell-variant"):
                self.fill()

    def test_a_qt_without_lists_stops_the_build(self):
        (self.qt / "sbom" / "qtbase.spdx").unlink()
        with self.assertRaisesRegex(bundle.BundleError, "no licence"):
            self.fill()


class Icons(unittest.TestCase):
    def test_they_are_made_from_the_drawing(self):
        self.assertEqual(convert.NOTE.read_text().split()[0], hashlib.sha256(convert.DRAWING.read_bytes()).hexdigest(),
                         "run packaging/icons/convert.py")

    def test_the_ico_has_every_size(self):
        data = convert.ICO.read_bytes()
        reserved, kind, count = struct.unpack_from("<HHH", data)
        self.assertEqual((reserved, kind, count), (0, 1, len(convert.ICO_SIZES)))
        for number, size in enumerate(convert.ICO_SIZES):
            width, height, _, _, _, bits, length, offset = struct.unpack_from("<BBBBHHII", data, 6 + 16 * number)
            self.assertEqual((width or 256, height or 256, bits), (size, size, 32))
            picture = data[offset:offset + length]
            self.assertEqual(len(picture), length)
            if size == 256:
                self.assertTrue(picture.startswith(b"\x89PNG"))
            else:
                self.assertEqual(struct.unpack_from("<Iii", picture), (40, size, size * 2))

    def test_the_icns_has_every_size(self):
        data = convert.ICNS.read_bytes()
        self.assertEqual((data[:4], struct.unpack_from(">I", data, 4)[0]), (b"icns", len(data)))
        at, sizes = 8, {}
        while at < len(data):
            length = struct.unpack_from(">I", data, at + 4)[0]
            self.assertEqual(data[at + 8:at + 12], b"\x89PNG")
            sizes[data[at:at + 4]] = struct.unpack_from(">I", data, at + 24)[0]
            at += length
        self.assertEqual(sizes, convert.ICNS_SIZES)

    def test_a_bitmap_is_turned_over_and_blue_comes_first(self):
        picture = convert.bitmap(2, bytes(range(16)))
        self.assertEqual(picture[40:56], bytes([10, 9, 8, 11, 14, 13, 12, 15, 2, 1, 0, 3, 6, 5, 4, 7]))
        self.assertEqual(picture[56:], bytes(8))
        with self.assertRaises(ValueError):
            convert.bitmap(2, b"")


class NamesAgree(unittest.TestCase):
    """What the packages say of the programs is what the programs say themselves."""

    APP_ID = "io.github.dogusp.AsyaDrive"

    def test_the_installer_cleans_up_what_the_programs_write(self):
        script = read("packaging/windows/asya-drive.iss")
        self.assertIn(f'#define Id "{self.APP_ID}"', script)
        self.assertIn(f'pub const APPLICATION_ID: &str = "{self.APP_ID}";', read("crates/desktop/src/lib.rs"))
        login = read("crates/desktop/src/windows/autostart.rs")
        self.assertIn('const NAME: &str = "Asya Drive";', login)
        self.assertIn('#define Name "Asya Drive"', script)
        for key in re.findall(r'^const (?:PLACE|APPROVED): &str = r"(.*)";$', login, re.MULTILINE):
            self.assertIn(key, script)
        explorer = read("crates/cloud-files/src/windows/explorer.rs")
        self.assertIn(re.search(r'^const LIST: &str = r"(.*)";$', explorer, re.MULTILINE)[1], script)
        self.assertIn(r'r"{LIST}\AsyaDrive!{user}!{id}"', explorer)
        self.assertIn("'AsyaDrive!' + User + '!'", script)
        self.assertIn(f'"{self.APP_ID}/"', read("crates/secrets/src/vault/parts.rs"))
        self.assertIn("Secrets = '{#Id}/';", script)

    def test_an_update_never_mixes_two_versions(self):
        script = read("packaging/windows/asya-drive.iss")
        settings = script.split("[Setup]")[1].split("[Files]")[0].splitlines()
        # Inno Setup clears [InstallDelete] before it copies, and doesn't bring it back when the copying fails.
        self.assertNotIn("[InstallDelete]", script)
        for line in ("CloseApplications=no", "AllowCancelDuringInstall=no", "RedirectionGuard=no"):
            self.assertIn(line, settings)
        self.assertIn("SetupMutex=Global\\{#Id}.Setup.{username}", settings)
        self.assertEqual(script.count("ExpandConstant('Global\\{#Id}.Setup.{username}')"), 2)
        # Inno Setup runs [Run] before the version before stops counting.
        run = script.split("\n[Run]\n")[1].split("[Code]")[0]
        self.assertNotIn("asya-drived.exe", run)
        # The list first, the service last, and nothing twice.
        files = re.findall(r'^Source: "{#Bundle}\\(.*?)"', script, re.MULTILINE)
        self.assertEqual(files, ["asya-drive.files", "*", "asya-drive-cli.exe", "asya-drive.exe", "asya-drived.exe"])
        self.assertEqual(sorted(re.search(r'Excludes: "(.*?)"', script)[1].split(",")),
                         sorted("\\" + name for name in files if name != "*"))
        name = re.search(r"ListName = '(.*)';", script)[1]
        self.assertIn(f'cp "$work/files" "$bundle/{name}"', read("packaging/windows/build.sh"))

    def test_no_line_of_the_installers_code_looks_like_an_order_to_its_preprocessor(self):
        code = read("packaging/windows/asya-drive.iss").split("[Code]")[1]
        self.assertEqual(re.findall(r"^\s*#.*$", code, re.MULTILINE), [])

    def test_the_app_is_ours(self):
        info = plistlib.loads((PACKAGING / "macos" / "Info.plist").read_bytes())
        self.assertEqual(info["CFBundleIdentifier"], self.APP_ID)
        self.assertEqual(info["CFBundleExecutable"], "asya-drive")
        self.assertTrue((PACKAGING / "macos" / (info["CFBundleIconFile"] + ".icns")).is_file())
        self.assertIn(f'MACOSX_DEPLOYMENT_TARGET={info["LSMinimumSystemVersion"]}\n', read("packaging/macos/build.sh"))
        self.assertIn('const LABEL: &str = "io.github.dogusp.AsyaDrive.daemon";',
                      read("crates/desktop/src/macos/autostart.rs"))
        self.assertIn("LaunchAgents/io.github.dogusp.AsyaDrive.daemon.plist", read("docs/GUIDE.md"))

    def test_each_variable_for_qts_places_is_taken_away(self):
        said = re.search(r"VARIABLES: \[&str; \d+\] = \[(.*?)\];", read("app/src/bridge/own_qt.rs"), re.DOTALL)[1]
        self.assertEqual(re.findall(r'"(\w+)"', said), re.findall(r'qunsetenv\("(\w+)"\)', read("app/cpp/own_qt.cpp")))

    def test_no_secret_is_where_cargo_runs(self):
        folder = ROOT / ".github" / "workflows"
        with_secrets = [path.name for path in sorted(folder.glob("*.yml")) if "secrets." in path.read_text(encoding="utf-8")]
        self.assertEqual(with_secrets, ["release.yml"])
        for job in re.split(r"^  (?=[\w-]+:$)", read(".github/workflows/release.yml"), flags=re.MULTILINE):
            if "secrets." in job:
                self.assertIn("    environment: release\n", job)
                self.assertNotIn("lay-out", job)

    def test_the_manifests_are_xml(self):
        for name in ("program", "background"):
            ElementTree.fromstring((PACKAGING / "windows" / f"{name}.manifest").read_bytes())

    def test_each_package_says_which_it_is(self):
        kinds = read("crates/ipc/src/types.rs") + "".join(
            path.read_text(encoding="utf-8") for path in (ROOT / "crates/ipc/src/types").rglob("*.rs"))
        for system in ("windows", "macos"):
            self.assertIn(f'"{system}"', kinds)
            self.assertIn(f"export ASYA_DRIVE_INSTALL_KIND={system} ASYA_DRIVE_RELEASED=$released\n",
                          read(f"packaging/{system}/build.sh"))

    def test_qts_source_is_the_one_that_is_built_with(self):
        programs = read(".github/ports/qt.txt")
        sources = read(".github/ports/qt-sources.txt")
        versions = set(re.findall(r"/(\d+\.\d+\.\d+)-0-\d+qt", programs))
        self.assertEqual(versions, set(re.findall(r"-src-(\d+\.\d+\.\d+)\.tar\.xz$", sources, re.MULTILINE)))
        self.assertEqual(len(versions), 1)
        self.assertEqual(set(re.findall(r"-0-\d+(qt[a-z]+)-", programs)),
                         set(re.findall(r"/(qt[a-z]+)-everywhere", sources)))


class Scripts(unittest.TestCase):
    def test_bash_can_read_them(self):
        for name in ("packaging/windows/build.sh", "packaging/windows/test.sh", "packaging/macos/build.sh",
                     "packaging/macos/test.sh", ".github/ports/qt.sh", "packaging/run.sh", "packaging/collect.sh"):
            with self.subTest(name=name):
                self.assertTrue((ROOT / name).stat().st_mode & 0o100, "it can't be run")
                read_ = subprocess.run(["bash", "-n", str(ROOT / name)], capture_output=True, text=True, check=False)
                self.assertEqual(read_.returncode, 0, read_.stderr)

    def test_the_tests_run_only_where_they_may(self):
        for system in ("windows", "macos"):
            ran = subprocess.run(["bash", str(PACKAGING / system / "test.sh"), "a", "b"], env={"PATH": "/usr/bin:/bin"},
                                 capture_output=True, text=True, check=False)
            self.assertEqual(ran.returncode, 2, ran.stderr)


if __name__ == "__main__":
    unittest.main()
