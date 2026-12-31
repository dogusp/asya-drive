# SPDX-License-Identifier: GPL-3.0-or-later
"""Tests of packaging/package.py.

Run: python3 -I -m unittest discover -s packaging/tests -p 'test_*.py'
"""

import importlib.util
import json
import os
import shutil
import subprocess
import tarfile
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SPEC = importlib.util.spec_from_file_location("package", ROOT / "packaging/package.py")
package = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(package)


class Versions(unittest.TestCase):
    def test_native_form_sorts_before_the_release(self):
        self.assertEqual(package.native_version("0.1.0-dev"), "0.1.0~dev")
        self.assertEqual(package.native_version("1.2.3-rc.1"), "1.2.3~rc.1")
        self.assertEqual(package.native_version("1.2.3"), "1.2.3")

    def test_refuses_what_has_no_native_form(self):
        for text in ("1.2", "v1.2.3", "1.2.3+build", "1.2.3-rc-1", "01.2.3", "1.2.3-", "1.2.3\n"):
            with self.subTest(text), self.assertRaises(package.PackageError):
                package.parse_version(text)


class Changelog(unittest.TestCase):
    TEXT = ("# Changelog\n\n## [Unreleased]\n\nnew\n\n## [0.2.0] - 2027-02-01\n\n- two\n\n"
            "## [0.1.0] - 2027-01-01\n\n- one\n\n[0.1.0]: https://example.org\n")

    def test_sections(self):
        self.assertEqual(package.changelog_sections(self.TEXT), [
            ("Unreleased", None, "new"), ("0.2.0", "2027-02-01", "- two"),
            ("0.1.0", "2027-01-01", "- one")])

    def test_refuses_an_odd_heading(self):
        with self.assertRaises(package.PackageError):
            package.changelog_sections("## [Unreleased]\n\n## 0.1.0\n")


class CargoSources(unittest.TestCase):
    LOCK = ('version = 4\n[[package]]\nname = "ours"\nversion = "0.1.0"\n'
            '[[package]]\nname = "cc"\nversion = "1.0.0"\n'
            'source = "{}"\nchecksum = "ab"\n')

    def test_a_crate_is_an_archive_and_its_checksum_file(self):
        archive, checksum = package.cargo_sources(self.LOCK.format(package.CRATES_IO))
        self.assertEqual(archive["url"], "https://static.crates.io/crates/cc/cc-1.0.0.crate")
        self.assertEqual((archive["sha256"], archive["dest"]), ("ab", "vendor/cc-1.0.0"))
        self.assertEqual(json.loads(checksum["contents"]), {"package": "ab", "files": {}})

    def test_refuses_another_registry(self):
        with self.assertRaises(package.PackageError):
            package.cargo_sources(self.LOCK.format("git+https://example.org/cc"))


class Archives(unittest.TestCase):
    def test_same_files_same_bytes(self):
        with tempfile.TemporaryDirectory() as scratch:
            made = []
            for number in (1, 2):
                folder = Path(scratch) / f"tree{number}"
                folder.mkdir()
                names = ["a", "b", "c"] if number == 1 else ["c", "b", "a"]
                for name in names:
                    (folder / name).write_text(name)
                (folder / "a").chmod(0o700 if number == 1 else 0o755)
                path = Path(scratch) / f"{number}.tar.xz"
                package.write_archive(folder, "top", path, 1_000_000)
                made.append(path.read_bytes())
            self.assertEqual(made[0], made[1])
            with tarfile.open(Path(scratch) / "1.tar.xz") as tar:
                self.assertEqual(tar.getnames(), ["top", "top/a", "top/b", "top/c"])


class Repository(unittest.TestCase):
    """The checks and `bump`, on a copy of the files they read."""

    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        members = package.tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]["members"]
        for name in ["Cargo.toml", "Cargo.lock", "CHANGELOG.md", "THIRD-PARTY-LICENSES",
                     package.METAINFO, "packaging/debian/control",
                     "packaging/rpm/asya-drive.spec", *[f"{m}/Cargo.toml" for m in members]]:
            (self.root / name).parent.mkdir(parents=True, exist_ok=True)
            shutil.copy(ROOT / name, self.root / name)
        for folder in ("crates/desktop/icons", "crates/desktop/src/tray"):
            shutil.copytree(ROOT / folder, self.root / folder)
        shutil.copytree(ROOT / "app/qml", self.root / "app/qml", dirs_exist_ok=True)
        # Only that they are there is looked at.
        (self.root / "docs/pictures").mkdir(parents=True)
        for picture in (ROOT / "docs/pictures").iterdir():
            (self.root / "docs/pictures" / picture.name).touch()

    def edit(self, name, old, new):
        path = self.root / name
        text = path.read_text()
        self.assertIn(old, text)
        path.write_text(text.replace(old, new, 1))

    def between_releases(self):
        """The copy with something to release, whether the repository is right at a release or not."""
        package.bump(self.root, "6.9.0-dev", "2027-01-14")
        self.edit("CHANGELOG.md", "## [Unreleased]\n", "## [Unreleased]\n\n- new\n")

    def test_the_repository_agrees(self):
        self.assertEqual(package.check(self.root), [])

    def test_a_release_and_the_next_development_version(self):
        self.between_releases()
        package.bump(self.root, "7.0.0", "2027-01-15")
        self.assertEqual(package.check(self.root, "v7.0.0"), [])
        self.assertTrue(package.notes(self.root, "7.0.0"))
        package.bump(self.root, "7.1.0-dev", "2027-01-15")
        self.assertEqual(package.check(self.root), [])
        self.edit("CHANGELOG.md", "## [Unreleased]\n", "## [Unreleased]\n\n- more\n")
        package.bump(self.root, "7.1.0", "2027-02-15")
        self.assertEqual(package.check(self.root, "v7.1.0"), [])
        self.assertEqual(package.metainfo_releases((self.root / package.METAINFO).read_text())[:2],
                         [("7.1.0", "2027-02-15"), ("7.0.0", "2027-01-15")])

    def test_the_pictures_are_those_of_the_release(self):
        def tags():
            text = (self.root / package.METAINFO).read_text()
            return set(package.re.findall(rf"<image>{package.re.escape(package.PICTURES)}/([^/]+)/", text))

        self.between_releases()
        before = tags()
        self.assertEqual(len(before), 1, "a development version shows the last release's")
        package.bump(self.root, "7.0.0", "2027-01-15")
        self.assertEqual(tags(), {"v7.0.0"})
        (self.root / "docs/pictures/main-window-light.png").unlink()
        self.assertEqual(len(package.check(self.root)), 1)

    def test_nothing_to_release_is_refused(self):
        self.between_releases()
        package.bump(self.root, "7.0.0", "2027-01-15")
        with self.assertRaises(package.PackageError):
            package.bump(self.root, "7.0.1", "2027-01-16")

    def test_a_development_version_has_no_tag(self):
        package.bump(self.root, "7.0.0-dev", "2027-01-15")
        self.assertTrue(package.check(self.root, "v7.0.0-dev"))

    def test_each_disagreement_is_found(self):
        self.between_releases()
        version = package.workspace_version(self.root)
        wrong = '<release version="9.9.9" date="2027-01-01"/>'
        releases = {"<releases/>": f"<releases>{wrong}</releases>", "<releases>": f"<releases>{wrong}"}
        metainfo = (self.root / package.METAINFO).read_text()
        cases = {
            "Cargo.lock": (f'name = "asya-drived"\nversion = "{version}"',
                           'name = "asya-drived"\nversion = "9.9.9"'),
            "CHANGELOG.md": ("## [Unreleased]", "## [9.9.9] - 2027-01-01"),
            package.METAINFO: next(case for case in releases.items() if case[0] in metainfo),
            "crates/desktop/src/tray/mod.rs": ("-tray-idle-symbolic", "-tray-asleep-symbolic"),
            "packaging/debian/control": (" qml6-module-qtquick-shapes,\n", ""),
            "packaging/rpm/asya-drive.spec": (" AND Zlib", ""),
        }
        for name, (old, new) in cases.items():
            with self.subTest(name):
                original = (self.root / name).read_text()
                self.edit(name, old, new)
                self.assertEqual(len(package.check(self.root)),
                                 3 if name == "CHANGELOG.md" else 1)
                (self.root / name).write_text(original)


class BuildPrograms(unittest.TestCase):
    """What build-programs.sh builds in, with a stand-in for cargo that only says what it was given."""

    def build(self, kind, version, changelog):
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            (root / "vendor").mkdir()
            (root / "Cargo.lock").touch()
            (root / "Cargo.toml").write_text(f'[workspace.package]\nversion = "{version}"\n')
            (root / "CHANGELOG.md").write_text(changelog)
            tools = root / "tools"
            tools.mkdir()
            for name, script in {
                "pkg-config": "exit 0",
                "cargo": 'echo "$ASYA_DRIVE_INSTALL_KIND,$ASYA_DRIVE_RELEASED"',
            }.items():
                (tools / name).write_text(f"#!/bin/sh\n{script}\n")
                (tools / name).chmod(0o755)
            environment = {"PATH": f"{tools}:{os.environ['PATH']}"}
            if kind is not None:
                environment["ASYA_DRIVE_INSTALL_KIND"] = kind
            return subprocess.run(["sh", str(ROOT / "packaging/build-programs.sh")], cwd=root,
                                  env=environment, capture_output=True, text=True, check=False)

    CHANGELOG = "## [Unreleased]\n\n## [1.2.0] - 2027-02-14\n\n- a\n\n## [1.1.0] - 2027-01-20\n"

    def test_a_release_has_its_package_and_its_day(self):
        for kind in ("flatpak", "rpm_dnf", "rpm_zypper", "deb"):
            built = self.build(kind, "1.2.0", self.CHANGELOG)
            self.assertEqual((built.returncode, built.stdout), (0, f"{kind},2027-02-14\n"),
                             built.stderr)

    def test_a_development_version_has_no_day(self):
        built = self.build("deb", "1.3.0-dev", self.CHANGELOG)
        self.assertEqual((built.returncode, built.stdout), (0, "deb,\n"), built.stderr)

    def test_a_build_that_would_say_something_wrong_is_refused(self):
        for kind, version in ((None, "1.2.0"), ("rpm", "1.2.0"), ("deb", "1.3.0")):
            with self.subTest(kind=kind, version=version):
                built = self.build(kind, version, self.CHANGELOG)
                self.assertNotEqual(built.returncode, 0)
                self.assertEqual(built.stdout, "")

    def test_every_package_names_itself(self):
        for name, said in {
            "rpm/asya-drive.spec": ["ASYA_DRIVE_INSTALL_KIND=rpm_dnf\n",
                                    "ASYA_DRIVE_INSTALL_KIND=rpm_zypper\n"],
            "debian/rules": ["export ASYA_DRIVE_INSTALL_KIND = deb\n"],
            f"flatpak/{package.APP_ID}.yml": ["ASYA_DRIVE_INSTALL_KIND: flatpak\n"],
        }.items():
            text = (ROOT / "packaging" / name).read_text()
            for line in said:
                self.assertIn(line, text)


class Removal(unittest.TestCase):
    """What the scripts of the service's package say when it was removed. They only tell."""

    # Whether each script is told of a removal, in its package manager's own way.
    CASES = {
        "deb": {True: ["remove"], False: ["upgrade", "purge", "failed-upgrade", "disappear"]},
        "rpm": {True: ["0"], False: ["1", "2"]},
    }

    @staticmethod
    def script(kind):
        if kind == "deb":
            return (ROOT / "packaging/debian/asya-drive-daemon.postrm").read_text()
        spec = (ROOT / "packaging/rpm/asya-drive.spec").read_text()
        body = spec.split("\n%postun daemon\n", 1)[1].split("\n%files\n", 1)[0]
        # systemd's own macros are rpm's to fill in.
        return "".join(line for line in body.splitlines(keepends=True) if not line.startswith("%"))

    def run_script(self, kind, argument):
        with tempfile.TemporaryDirectory() as scratch:
            tool = Path(scratch) / "deb-systemd-invoke"
            tool.write_text("#!/bin/sh\nexit 1\n")
            tool.chmod(0o755)
            environment = {"PATH": f"{scratch}:{os.environ['PATH']}", "HOME": "/nowhere"}
            return subprocess.run(["sh", "-c", self.script(kind), "script", argument],
                                  env=environment, capture_output=True, text=True, check=False)

    def test_only_a_removal_tells_where_the_files_are(self):
        said = set()
        for kind, cases in self.CASES.items():
            for tells, arguments in cases.items():
                for argument in arguments:
                    with self.subTest(kind=kind, argument=argument):
                        ran = self.run_script(kind, argument)
                        self.assertEqual((ran.returncode, ran.stderr), (0, ""))
                        self.assertEqual(bool(ran.stdout), tells)
                        if tells:
                            said.add(ran.stdout)
        self.assertEqual(len(said), 1, "both kinds of package say the same")
        text = said.pop()
        for word in ("asya-drive-cli before-removal", "(Asya Drive)"):
            self.assertIn(word, text)
        self.assertLessEqual(max(map(len, text.splitlines())), 80)

    def test_a_removal_that_cannot_tell_does_not_fail(self):
        for kind, cases in self.CASES.items():
            with self.subTest(kind=kind):
                script = f"exec >&-\n{self.script(kind)}"
                ran = subprocess.run(["sh", "-c", script, "script", cases[True][0]],
                                     capture_output=True, text=True, check=False)
                self.assertEqual(ran.returncode, 0, ran.stderr)

    def stopped_by(self, kind, argument):
        """What the script that runs before the files go asks of systemd, one call a line."""
        if kind == "deb":
            script = (ROOT / "packaging/debian/asya-drive-daemon.prerm").read_text()
        else:
            spec = (ROOT / "packaging/rpm/asya-drive.spec").read_text()
            script = spec.split("\n%preun daemon\n", 1)[1].split("\n%postun daemon\n", 1)[0]
            self.assertNotRegex(script, "(?m)^%", "a macro of systemd's disables the users' units")
        with tempfile.TemporaryDirectory() as scratch:
            for name in ("systemctl", "deb-systemd-invoke"):
                tool = Path(scratch) / name
                # Two users are logged in. Every call fails, which must not stop the removal.
                tool.write_text(f"""#!/bin/sh
case "$*" in *list-units*)
    echo "user@1000.service loaded active running User Manager for UID 1000"
    echo "user@1001.service loaded active running User Manager for UID 1001"
    exit 0;;
esac
echo "$*" >> "{scratch}/calls"
exit 1
""")
                tool.chmod(0o755)
            # As on a computer that systemd started, wherever this runs.
            script = script.replace("/run/systemd/system", scratch)
            ran = subprocess.run(["sh", "-c", script, "script", argument],
                                 env={"PATH": f"{scratch}:{os.environ['PATH']}"},
                                 capture_output=True, text=True, check=False)
            self.assertEqual((ran.returncode, ran.stderr), (0, ""))
            calls = Path(scratch) / "calls"
            return calls.read_text().splitlines() if calls.exists() else []

    def test_a_removal_stops_the_service_and_leaves_start_at_login(self):
        for kind, removal, users in (("deb", "remove", 1), ("rpm", "0", 2)):
            with self.subTest(kind=kind):
                calls = self.stopped_by(kind, removal)
                stops = [call for call in calls if " stop " in call]
                self.assertEqual(["asya-drived" in call for call in stops],
                                 [True] * users + [False] * users, "the daemon first")
                for call in calls:
                    if "disable" in call:
                        self.assertIn("--global", call, "a user's own choice was changed")

    def test_an_upgrade_stops_nothing_before_the_files_change(self):
        for kind, upgrade in (("deb", "upgrade"), ("rpm", "1")):
            with self.subTest(kind=kind):
                self.assertEqual(self.stopped_by(kind, upgrade), [])

    def test_no_script_goes_into_a_home_folder(self):
        spec = (ROOT / "packaging/rpm/asya-drive.spec").read_text()
        scripts = [spec.split("\n%post daemon\n", 1)[1].split("\n%files\n", 1)[0]]
        scripts += [path.read_text() for name in ("postinst", "prerm", "postrm")
                    for path in (ROOT / "packaging/debian").glob(f"*.{name}")]
        self.assertGreaterEqual(len(scripts), 4)
        for script in scripts:
            for word in ("/home", "$HOME", "~/", "getent", ".local"):
                self.assertNotIn(word, script)


if __name__ == "__main__":
    unittest.main()
