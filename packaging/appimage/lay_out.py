#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Lays the folder of the AppImage out: the programs, the parts of Qt that the window uses, and the libraries they need.

    lay_out.py <Qt> <programs> <AppDir>

<Qt> is the unpacked Qt that the window is built with, <programs> the folder with the built programs. It follows what
each file needs, and stops at a library that no list below names: whether one is carried is decided, not found out by a
user whose computer doesn't have it.

Tests: python3 -I -m unittest discover -s packaging/tests -p 'test_*.py'
"""

from __future__ import annotations

import re
import shutil
import subprocess
import sys
from collections.abc import Callable, Iterable
from pathlib import Path
from typing import NamedTuple

HERE = Path(__file__).resolve().parent

PROGRAMS = ("asya-drive", "asya-drived", "asya-drive-cli", "asya-drive-mount")
# How the programs find the libraries (build-appimage.sh links them so). Of the old kind, DT_RPATH: that one counts for the
# libraries of a library too, and those of the distribution name no place.
OWN_PLACE = "$ORIGIN/../lib"

# The window's: Wayland and X11, the desktop's own settings, typing with accents and other scripts, and what draws.
PLUGINS = (
    "platforms/libqwayland.so",
    "platforms/libqxcb.so",
    # The hidden window of the tests.
    "platforms/libqoffscreen.so",
    "platformthemes/libqxdgdesktopportal.so",
    "platforminputcontexts/libcomposeplatforminputcontextplugin.so",
    "platforminputcontexts/libibusplatforminputcontextplugin.so",
    "wayland-shell-integration/libxdg-shell.so",
    "wayland-graphics-integration-client/libqt-plugin-wayland-egl.so",
    "wayland-graphics-integration-client/libdmabuf-server.so",
    "wayland-graphics-integration-client/libdrm-egl-server.so",
    "wayland-graphics-integration-client/libshm-emulation-server.so",
    "wayland-graphics-integration-client/libvulkan-server.so",
    "xcbglintegrations/libqxcb-egl-integration.so",
    "xcbglintegrations/libqxcb-glx-integration.so",
)

# What the window's QML files import, and what those modules import in turn.
QML_MODULES = ("QML", "QtQml", "QtQml/Models", "QtQml/WorkerScript", "QtQuick", "QtQuick/Effects",
               "QtQuick/Layouts", "QtQuick/Shapes", "QtQuick/Templates", "QtQuick/Window")

# Every desktop has them, and its graphics driver uses them too: an older one of ours, loaded first, would break that.
SYSTEM = frozenset((
    "ld-linux-x86-64.so.2", "libc.so.6", "libdl.so.2", "libm.so.6", "libpthread.so.0", "librt.so.1", "libresolv.so.2",
    "libgcc_s.so.1", "libstdc++.so.6",
    "libEGL.so.1", "libGL.so.1", "libXau.so.6", "libXdmcp.so.6", "libX11.so.6", "libX11-xcb.so.1", "libxcb.so.1",
    "libxcb-glx.so.0", "libxcb-randr.so.0", "libxcb-shm.so.0", "libxcb-sync.so.1", "libxcb-xfixes.so.0", "libwayland-client.so.0",
    "libdbus-1.so.3", "libfontconfig.so.1", "libfreetype.so.6", "libglib-2.0.so.0", "libgthread-2.0.so.0",
    "libgssapi_krb5.so.2", "libbrotlicommon.so.1", "libbrotlidec.so.1", "libz.so.1", "libzstd.so.1",
))

# Not on every computer, and shared with nothing of the system: taken from the distribution it is built on.
CARRIED = frozenset((
    "libwayland-cursor.so.0", "libwayland-egl.so.1",
    "libxcb-cursor.so.0", "libxcb-icccm.so.4", "libxcb-image.so.0", "libxcb-keysyms.so.1", "libxcb-render.so.0",
    "libxcb-render-util.so.0", "libxcb-shape.so.0", "libxcb-util.so.1", "libxcb-xkb.so.1",
    # These two share their insides, so they come together.
    "libxkbcommon.so.0", "libxkbcommon-x11.so.0",
))


class LayOutError(Exception):
    """The AppImage can't be made like this; the message says why."""


class Dynamic(NamedTuple):
    """What a program or library says to the loader."""

    needed: tuple[str, ...]
    rpath: str
    runpath: str


class Package(NamedTuple):
    """The distribution's package of a library."""

    name: str
    version: str
    licence: str
    # What it was built from, with others: only one of them may have the texts.
    source: str
    texts: tuple[Path, ...]


def read_dynamic(output: str) -> Dynamic:
    """From the output of `readelf --dynamic --wide`."""
    def values(tag: str) -> list[str]:
        return re.findall(rf"\({tag}\)[^\[\n]*\[(.*)\]$", output, re.MULTILINE)
    return Dynamic(tuple(values("NEEDED")), ":".join(values("RPATH")), ":".join(values("RUNPATH")))


def dynamic_of(file: Path) -> Dynamic:
    return read_dynamic(subprocess.run(["readelf", "--dynamic", "--wide", str(file)], check=True, capture_output=True,
                                       text=True).stdout)


def system_library(name: str) -> Path:
    """Where the distribution has the library `name`."""
    known = subprocess.run(["ldconfig", "-p"], check=True, capture_output=True, text=True).stdout
    for line in known.splitlines():
        found = re.match(r"\s*(\S+) \(libc6,x86-64[^)]*\) => (/\S+)$", line)
        if found and found[1] == name:
            return Path(found[2]).resolve()
    raise LayOutError(f"{name} is not installed here")


def package_of(library: Path) -> Package:
    """The package that `library` is from, asked of rpm."""
    def rpm(*question: str) -> str:
        return subprocess.run(["rpm", "--query", *question], check=True, capture_output=True, text=True).stdout
    name, version, licence, source = rpm(
        "--file", "--queryformat", "%{NAME}\n%{VERSION}-%{RELEASE}\n%{LICENSE}\n%{SOURCERPM}\n",
        str(library)).splitlines()[:4]
    texts = tuple(Path(line) for line in rpm("--licensefiles", name).splitlines() if line.startswith("/"))
    return Package(name, version, licence, source, tuple(text for text in texts if text.is_file()))


def module_imports(qmldir: str) -> set[str]:
    """The folders of the modules that a qmldir names."""
    names = re.findall(r"^(?:optional |default )?(?:import|depends) (\S+)", qmldir, re.MULTILINE)
    return {name.replace(".", "/") for name in names}


def copy(file: Path, place: Path, mode: int = 0o644) -> None:
    place.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(file, place)
    place.chmod(mode)


def lay_out(qt: Path, programs: Path, app: Path, dynamic: Callable[[Path], Dynamic] = dynamic_of,
            library: Callable[[str], Path] = system_library) -> dict[str, Path]:
    """Fills `app`/usr. Returns the carried libraries of the distribution, each with where it was."""
    usr = app / "usr"
    waiting: list[Path] = []

    def take(file: Path, place: Path, mode: int = 0o644) -> None:
        if not file.is_file():
            raise LayOutError(f"{file} is not there")
        copy(file, place, mode)
        waiting.append(place)

    for name in PROGRAMS:
        take(programs / name, usr / "bin" / name, 0o755)
        if dynamic(usr / "bin" / name).rpath != OWN_PLACE:
            raise LayOutError(f"{name} does not look for its libraries in the AppImage alone")
    for name in PLUGINS:
        take(qt / "plugins" / name, usr / "plugins" / name)
    for name in QML_MODULES:
        folder = qt / "qml" / name
        if not (folder / "qmldir").is_file():
            raise LayOutError(f"Qt has no QML module {name}")
        missing = module_imports((folder / "qmldir").read_text(encoding="utf-8")) - set(QML_MODULES)
        if missing:
            raise LayOutError(f"the QML module {name} imports one that is not taken: {', '.join(sorted(missing))}")
        for file in sorted(folder.iterdir()):
            if file.suffix == ".so":
                take(file, usr / "qml" / name / file.name)
            elif file.is_file() and file.suffix != ".qmltypes":
                copy(file, usr / "qml" / name / file.name)

    carried: dict[str, Path] = {}
    unknown: dict[str, str] = {}
    done: set[str] = set()
    while waiting:
        file = waiting.pop()
        for name in dynamic(file).needed:
            if name in SYSTEM or name in done:
                continue
            done.add(name)
            own = qt / "lib" / name
            if own.is_file():
                take(own, usr / "lib" / name)
            elif name in CARRIED:
                carried[name] = library(name)
                take(carried[name], usr / "lib" / name)
            else:
                unknown[name] = file.name
    if unknown:
        raise LayOutError("on no list of lay_out.py: "
                          + ", ".join(f"{name} (for {file})" for name, file in sorted(unknown.items())))
    return carried


def write_licences(carried: dict[str, Path], ours: Path, folder: Path,
                   package: Callable[[Path], Package] = package_of) -> None:
    """Puts the licences of what is neither ours nor Qt's into `folder`. `ours` has the texts that packages leave out."""
    packages = {name: package(file) for name, file in sorted(carried.items())}
    of_source: dict[str, set[Path]] = {}
    for source in packages.values():
        of_source.setdefault(source.source, set()).update(source.texts)
    lines = []
    for name, source in packages.items():
        lines.append(f"{name}: {source.name} {source.version} ({source.licence})\n")
        target = folder / "libraries" / source.name
        instead = ours / f"{source.name}.txt"
        texts = of_source[source.source]
        if texts:
            for text in sorted(texts):
                copy(text, target / text.name)
        elif instead.is_file():
            copy(instead, target / "COPYING")
        else:
            raise LayOutError(f"the package {source.name} has no licence text, and packaging/appimage/licences neither")
    folder.mkdir(parents=True, exist_ok=True)
    (folder / "libraries.txt").write_text("".join(lines), encoding="utf-8")
    copy(ours / "icu.txt", folder / "icu.txt")
    for text in sorted((ours / "runtime").glob("*.txt")):
        copy(text, folder / "runtime" / text.name)


def main(arguments: Iterable[str]) -> int:
    try:
        qt, programs, app = (Path(argument) for argument in arguments)
    except ValueError:
        print("usage: lay_out.py <Qt> <programs> <AppDir>", file=sys.stderr)
        return 2
    try:
        write_licences(lay_out(qt, programs, app), HERE / "licences", app / "usr" / "licences")
    except (LayOutError, OSError, subprocess.CalledProcessError) as error:
        print(f"lay_out.py: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
