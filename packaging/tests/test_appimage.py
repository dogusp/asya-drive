# SPDX-License-Identifier: GPL-3.0-or-later
"""Tests of what the AppImage is made with: its lay-out, its start, the lists of what is fetched, and that the parts of the
project that know of each other agree. They need no container and no Qt.

Run: python3 -I -m unittest discover -s packaging/tests -p 'test_*.py'
"""

import hashlib
import importlib.util
import os
import re
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
APPIMAGE = ROOT / "packaging" / "appimage"


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


lay_out = load("lay_out", APPIMAGE / "lay_out.py")


def read(name):
    return (ROOT / name).read_text(encoding="utf-8")


def entries(name):
    """The lines of a list: checksum, address, file."""
    return [line.split() for line in read(name).splitlines() if line and not line.startswith("#")]


class Scratch(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory(prefix="asya-drive-appimage-tests-")
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)

    def make(self, name, text=""):
        path = self.folder / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)
        return path


class LayOut(Scratch):
    """With a made-up Qt; what each file needs is its own text."""

    def setUp(self):
        super().setUp()
        for name in lay_out.PROGRAMS:
            self.make(f"programs/{name}", "libQt6Gui.so.6 libc.so.6")
        for name in lay_out.PLUGINS:
            self.make(f"qt/plugins/{name}", "libQt6Gui.so.6")
        for name in lay_out.QML_MODULES:
            self.make(f"qt/qml/{name}/qmldir", f"module {name.replace('/', '.')}\n")
            self.make(f"qt/qml/{name}/plugins.qmltypes")
        self.make("qt/qml/QtQuick/libqtquick2plugin.so", "libQt6Gui.so.6")
        self.make("qt/lib/libQt6Gui.so.6", "libQt6Core.so.6 libxkbcommon.so.0 libEGL.so.1")
        self.make("qt/lib/libQt6Core.so.6", "libz.so.1")
        self.make("qt/lib/libQt6Unused.so.6")
        self.make("system/libxkbcommon.so.0", "libxcb-util.so.1")
        self.make("system/libxcb-util.so.1", "libxcb.so.1")
        self.rpath = lay_out.OWN_PLACE

    def dynamic(self, file):
        return lay_out.Dynamic(tuple(file.read_text().split()), self.rpath, "")

    def lay_out(self):
        return lay_out.lay_out(self.folder / "qt", self.folder / "programs", self.folder / "app", self.dynamic,
                               lambda name: self.folder / "system" / name)

    def test_what_is_needed_is_there_and_nothing_else(self):
        carried = self.lay_out()
        usr = self.folder / "app/usr"
        self.assertEqual({path.name for path in (usr / "lib").iterdir()},
                         {"libQt6Gui.so.6", "libQt6Core.so.6", "libxkbcommon.so.0", "libxcb-util.so.1"})
        self.assertEqual(set(carried), {"libxkbcommon.so.0", "libxcb-util.so.1"})
        self.assertEqual({path.name for path in (usr / "bin").iterdir()}, set(lay_out.PROGRAMS))
        self.assertTrue(all(path.stat().st_mode & 0o777 == 0o755 for path in (usr / "bin").iterdir()))
        self.assertTrue((usr / "qml/QtQuick/libqtquick2plugin.so").is_file())
        self.assertEqual(list(usr.rglob("*.qmltypes")), [])

    def test_a_library_that_nobody_decided_on_stops_the_build(self):
        self.make("system/libxcb-util.so.1", "libsurprise.so.3")
        with self.assertRaisesRegex(lay_out.LayOutError, r"libsurprise\.so\.3 \(for libxcb-util\.so\.1\)"):
            self.lay_out()

    def test_a_module_that_a_module_imports_has_to_be_taken(self):
        self.make("qt/qml/QtQuick/qmldir", "module QtQuick\nimport QtQml auto\noptional import QtQuick.Particles\n")
        with self.assertRaisesRegex(lay_out.LayOutError, "QtQuick/Particles"):
            self.lay_out()

    def test_a_part_that_is_missing_stops_the_build(self):
        for name in ("programs/asya-drive-mount", f"qt/plugins/{lay_out.PLUGINS[0]}", "qt/qml/QtQuick/Shapes/qmldir"):
            text = (self.folder / name).read_text()
            (self.folder / name).unlink()
            with self.subTest(name=name), self.assertRaises(lay_out.LayOutError):
                self.lay_out()
            self.make(name, text)
        self.lay_out()

    def test_a_program_that_looks_elsewhere_is_refused(self):
        for self.rpath in ("", "/opt/qt/lib", f"{lay_out.OWN_PLACE}:/opt/qt/lib"):
            with self.subTest(rpath=self.rpath), self.assertRaisesRegex(lay_out.LayOutError, "asya-drive"):
                self.lay_out()

    def test_no_library_is_on_both_lists(self):
        self.assertEqual(lay_out.SYSTEM & lay_out.CARRIED, frozenset())

    def test_the_output_of_readelf_is_read(self):
        output = ("Dynamic section at offset 0x2d58 contains 30 entries:\n"
                  "  Tag        Type                         Name/Value\n"
                  " 0x0000000000000001 (NEEDED)             Shared library: [libQt6Gui.so.6]\n"
                  " 0x0000000000000001 (NEEDED)             Shared library: [libc.so.6]\n"
                  " 0x000000000000000f (RPATH)              Library rpath: [$ORIGIN/../lib]\n"
                  " 0x000000000000000e (SONAME)             Library soname: [liba.so]\n")
        self.assertEqual(lay_out.read_dynamic(output),
                         lay_out.Dynamic(("libQt6Gui.so.6", "libc.so.6"), "$ORIGIN/../lib", ""))
        self.assertEqual(lay_out.read_dynamic(output.replace("RPATH", "RUNPATH")).runpath, "$ORIGIN/../lib")

    def test_the_imports_of_a_module_are_read(self):
        self.assertEqual(lay_out.module_imports("module A\nimport QtQml.Models auto\ndepends QtQuick auto\n"
                                                "optional plugin a\ndefault import QML\n"),
                         {"QtQml/Models", "QtQuick", "QML"})


class Licences(Scratch):
    def write(self, packages):
        self.make("ours/icu.txt", "icu")
        self.make("ours/runtime/libfuse.txt", "libfuse")
        lay_out.write_licences({name: Path(name) for name in packages}, self.folder / "ours", self.folder / "licences",
                               lambda file: packages[file.name])
        return self.folder / "licences"

    def test_each_library_has_its_text(self):
        text = self.make("rpm/COPYING", "from the package")
        self.make("ours/libxcb.txt", "ours")
        folder = self.write({
            "a.so": lay_out.Package("a", "1-1", "MIT", "a.src.rpm", (text,)),
            "a-x11.so": lay_out.Package("a-x11", "1-1", "MIT", "a.src.rpm", ()),
            "libxcb-util.so": lay_out.Package("libxcb", "2-1", "X11", "libxcb.src.rpm", ()),
        })
        self.assertEqual((folder / "libraries/a/COPYING").read_text(), "from the package")
        self.assertEqual((folder / "libraries/a-x11/COPYING").read_text(), "from the package")
        self.assertEqual((folder / "libraries/libxcb/COPYING").read_text(), "ours")
        self.assertEqual((folder / "libraries.txt").read_text(),
                         "a-x11.so: a-x11 1-1 (MIT)\na.so: a 1-1 (MIT)\nlibxcb-util.so: libxcb 2-1 (X11)\n")
        self.assertEqual((folder / "runtime/libfuse.txt").read_text(), "libfuse")
        self.assertEqual((folder / "icu.txt").read_text(), "icu")

    def test_a_library_without_a_text_stops_the_build(self):
        with self.assertRaisesRegex(lay_out.LayOutError, "package b has no licence text"):
            self.write({"b.so": lay_out.Package("b", "1-1", "MIT", "b.src.rpm", ())})

    def test_all_that_is_in_the_start_program_has_one(self):
        said = {re.match(r"appimage-(.*?)-v?\d", file)[1] for _, _, file in entries("packaging/appimage/sources.txt")}
        texts = {path.stem for path in (APPIMAGE / "licences/runtime").glob("*.txt")}
        self.assertEqual({"libfuse" if name == "fuse" else name for name in said}, texts)


class Start(Scratch):
    """AppRun, with programs that say who they are."""

    def setUp(self):
        super().setUp()
        self.top = self.folder / "a b"
        self.make("a b/AppRun", (APPIMAGE / "AppRun").read_text()).chmod(0o755)
        for name in lay_out.PROGRAMS:
            self.make(f"a b/usr/bin/{name}", f'#!/bin/sh\necho "{name}" "$#" "$@"\n').chmod(0o755)

    def start(self, *arguments, program=None):
        return subprocess.run([str(program or self.top / "AppRun"), *arguments], capture_output=True, text=True,
                              check=True).stdout.strip()

    def test_each_word_starts_its_program(self):
        self.assertEqual(self.start(), "asya-drive 0")
        self.assertEqual(self.start("a  b", "cli"), "asya-drive 2 a  b cli")
        self.assertEqual(self.start("--background-service"), "asya-drived 0")
        self.assertEqual(self.start("--mount-service"), "asya-drive-mount 0")
        self.assertEqual(self.start("cli", "accounts", "a  b"), "asya-drive-cli 2 accounts a  b")

    def test_it_is_started_through_a_link_too(self):
        link = self.folder / "program"
        link.symlink_to(self.top / "AppRun")
        self.assertEqual(self.start("--background-service", program=link), "asya-drived 0")

    def test_it_sets_no_variable_for_what_it_starts(self):
        self.make("a b/usr/bin/asya-drive", "#!/bin/sh\nenv\n")
        before = {"PATH": os.environ["PATH"], "HOME": "/nowhere"}
        ran = subprocess.run([str(self.top / "AppRun")], env=before, capture_output=True, text=True, check=True)
        names = {line.split("=")[0] for line in ran.stdout.splitlines()}
        # The shell's own.
        self.assertEqual(names - {"PWD", "SHLVL", "_", "OLDPWD"}, set(before))


class Fetch(Scratch):
    """fetch.sh with a stand-in for curl, which writes the address it was given."""

    def setUp(self):
        super().setUp()
        self.make("bin/curl", '#!/bin/bash\nwhile [ $# -gt 1 ]; do [ "$1" != -o ] || file=$2; shift; done\n'
                              'printf %s "$1" > "$file"\n').chmod(0o755)

    def fetch(self, checksum):
        self.make("list", f"# a list\n\n{checksum} https://example.org/a.tar b/a.tar\n")
        return subprocess.run([str(APPIMAGE / "fetch.sh"), str(self.folder / "list"), str(self.folder / "into")],
                              env={"PATH": f"{self.folder / 'bin'}:{os.environ['PATH']}"}, capture_output=True, text=True,
                              check=False)

    def test_what_is_right_is_kept(self):
        address = "https://example.org/a.tar"
        ran = self.fetch(hashlib.sha256(address.encode()).hexdigest())
        self.assertEqual(ran.returncode, 0, ran.stderr)
        self.assertEqual((self.folder / "into/b/a.tar").read_text(), address)

    def test_what_is_not_stops_it(self):
        self.assertNotEqual(self.fetch("0" * 64).returncode, 0)


class PartsAgree(unittest.TestCase):
    APP_ID = "io.github.dogusp.AsyaDrive"

    def test_the_lists_are_checksums_and_secure_addresses(self):
        for name in ("build.txt", "sources.txt"):
            for checksum, address, file in entries(f"packaging/appimage/{name}"):
                with self.subTest(file=file):
                    self.assertRegex(checksum, r"^[0-9a-f]{64}$")
                    self.assertTrue(address.startswith("https://"))
                    self.assertNotIn("..", file)

    def test_the_words_for_the_services_are_apprun_s(self):
        start = read("packaging/appimage/AppRun")
        programs = dict(re.findall(r"^    (--[\w-]+)\) program=([\w-]+) ;;$", start, re.MULTILINE))
        words = dict(re.findall(r'^pub const (\w+): &str = "(--[\w-]+)";$', read("crates/portable/src/appimage.rs"),
                                re.MULTILINE))
        self.assertEqual({programs[words["BACKGROUND_SERVICE"]], programs[words["MOUNT_SERVICE"]]},
                         {"asya-drived", "asya-drive-mount"})
        self.assertEqual(programs[words["MOUNT_SERVICE"]], "asya-drive-mount")

    def test_the_services_have_the_names_of_the_installed_ones(self):
        offered = read("crates/ipc/src/linux/appimage.rs").split("const SERVICES")[1].split("];")[0]
        self.assertIn("(BUS_NAME, appimage::BACKGROUND_SERVICE)", offered)
        mount = re.search(r'pub const MOUNT_NAME: &str = "(.*)";', read("crates/vfs/src/bus.rs"))[1]
        self.assertIn(f'"{mount}"', offered)
        self.assertTrue((ROOT / f"packaging/dbus/{mount}.service").is_file())

    def test_every_module_that_the_window_imports_is_taken(self):
        imports = set()
        for file in (ROOT / "app/qml").rglob("*.qml"):
            imports.update(re.findall(r"^import (Qt[\w.]*|QML)", file.read_text(encoding="utf-8"), re.MULTILINE))
        self.assertTrue(imports)
        self.assertEqual({name.replace(".", "/") for name in imports} - set(lay_out.QML_MODULES), set())

    def test_it_says_which_package_it_is(self):
        build = read("packaging/containers/build-appimage.sh")
        self.assertIn("ASYA_DRIVE_INSTALL_KIND=appimage", build)
        self.assertIn('"appimage"', read("crates/ipc/src/types/version.rs"))
        self.assertIn("deb | appimage)", read("packaging/build-programs.sh"))
        self.assertIn(lay_out.OWN_PLACE, build)

    def test_rust_is_fetched_whole_and_checked(self):
        image = read("packaging/containers/appimage.Containerfile")
        files = {file: address for _, address, file in entries("packaging/appimage/build.txt")}
        parts = re.search(r"for part in (.*); do", image)[1].split()
        self.assertEqual(set(parts), {"rustc", "cargo", "rust-std"})
        versions = {re.search(rf"/{part}-(\d+\.\d+\.\d+)-x86_64-", files[f"{part}.tar.xz"])[1] for part in parts}
        self.assertEqual(len(versions), 1, "its parts are of one version")
        commands = "\n".join(line for line in image.splitlines() if not line.startswith("#"))
        self.assertNotRegex(commands, "curl|wget|https:|rustup")

    def test_qt_is_the_one_of_the_other_packages(self):
        files = {file: (checksum, address) for checksum, address, file in entries("packaging/appimage/build.txt")}
        version = re.search(r"/(\d+\.\d+\.\d+)-0-\d+qtbase", read(".github/ports/qt.txt"))[1]
        for name in ("qtbase", "qtdeclarative", "icu"):
            self.assertIn(f"/{version}-0-", files[f"{name}.7z"][1])
        for checksum, address in (line.split() for line in read(".github/ports/qt-sources.txt").splitlines()
                                  if line and not line.startswith("#")):
            self.assertEqual(files[f"qt-sources/{address.rsplit('/', 1)[1]}"],
                             (checksum, f"https://download.qt.io/official_releases/{address}"))

    def test_the_sources_are_those_that_the_notice_names(self):
        notice = read("packaging/appimage/SOURCES.txt")
        files = [file for _, _, file in entries("packaging/appimage/sources.txt")]
        self.assertTrue(all(file.startswith("appimage-") for file in files))
        runtime = re.search(r"type2-runtime (\d+)", notice)[1]
        self.assertIn(f"appimage-type2-runtime-{runtime}.tar.gz", files)
        self.assertIn(f"/{runtime}/runtime-x86_64", read("packaging/appimage/build.txt"))
        self.assertIn(f"appimage-fuse-{re.search(r'libfuse (\d+\.\d+\.\d+)', notice)[1]}.tar.xz", files)

    def test_an_update_finds_the_file_of_a_release(self):
        build = read("packaging/containers/build-appimage.sh")
        self.assertIn('name="Asya-Drive-$VERSION-x86_64.AppImage"', build)
        self.assertIn('"gh-releases-zsync|dogusp|asya-drive|latest|Asya-Drive-*-x86_64.AppImage.zsync"', build)

    def test_the_scripts_can_be_read_and_run(self):
        for name in ("packaging/appimage/AppRun", "packaging/appimage/fetch.sh", "packaging/containers/build-appimage.sh"):
            with self.subTest(name=name):
                self.assertTrue((ROOT / name).stat().st_mode & 0o100, "it can't be run")
                ran = subprocess.run(["bash", "-n", str(ROOT / name)], capture_output=True, text=True, check=False)
                self.assertEqual(ran.returncode, 0, ran.stderr)


if __name__ == "__main__":
    unittest.main()
