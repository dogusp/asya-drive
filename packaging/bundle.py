#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""What the builds of the .exe, the .dmg and the AppImage have in common (packaging/windows/build.sh,
packaging/macos/build.sh, packaging/containers/build-appimage.sh).

    bundle.py version                               the version in the forms they need, one `name=value` a line
    bundle.py licences <windows|macos|appimage> <Qt> <sources> <folder>
                                                    fills <folder> with every licence text and notice of the package

<Qt> is the unpacked Qt that is built with, <sources> the folder with the archives of its source
(.github/ports/qt.sh). The second form stops when a part of Qt has a licence without a text: a package without one
must not go out.

Tests: python3 -I -m unittest discover -s packaging/tests -p 'test_*.py'
"""

from __future__ import annotations

import argparse
import posixpath
import re
import shutil
import sys
import tarfile
from pathlib import Path
from typing import NamedTuple

ROOT = Path(__file__).resolve().parent.parent
# How the head of THIRD-PARTY-LICENSES ends since it is for these packages too (packaging/licenses/generate.py). The one
# before says that Qt comes from the system, and doesn't have the crates of Windows and macOS.
FOR_ALL_SYSTEMS = "and macOS bring it, with its licences beside this file."
# Words of an SPDX expression that are no licence.
NO_LICENCE = {"AND", "OR", "WITH", "NONE", "NOASSERTION"}


class BundleError(Exception):
    """The package can't be made like this; the message says why."""


def version_values(cargo: str, changelog: str) -> dict[str, str]:
    """The version of Cargo.toml: whole, as numbers alone, and the day it was released (empty for a development one)."""
    found = re.search(r'^version = "((\d+\.\d+\.\d+)(-[0-9A-Za-z.]+)?)"$', cargo, re.MULTILINE)
    if found is None:
        raise BundleError("Cargo.toml has no version")
    version, numbers, suffix = found.groups()
    day = re.search(rf"^## \[{re.escape(version)}\] - (\d{{4}}-\d\d-\d\d)$", changelog, re.MULTILINE)
    if day is None and suffix is None:
        raise BundleError(f"CHANGELOG.md has no day for {version}")
    return {"version": version, "numbers": numbers, "released": day[1] if day else ""}


def named_licences(lists: list[str]) -> set[str]:
    """The licences that Qt's lists of its parts (SPDX) name and don't have the text of themselves."""
    named: set[str] = set()
    inside: set[str] = set()
    for text in lists:
        for terms in re.findall(r"^PackageLicense(?:Concluded|Declared): (.*)$", text, re.MULTILINE):
            named.update(re.findall(r"[^\s()]+", terms))
        inside.update(re.findall(r"^LicenseID: (\S+)$", text, re.MULTILINE))
    return named - NO_LICENCE - inside


class Part(NamedTuple):
    """A part that Qt's lists name."""

    name: str
    terms: str
    # The place of its own notice in Qt's source, `qtbase/src/…`; empty for one that names none, as Qt's own parts.
    notice: str


def parts_of(lists: list[str]) -> list[Part]:
    parts = []
    for text in lists:
        for block in re.split(r"^(?=PackageName: )", text, flags=re.MULTILINE):
            name = re.match(r"PackageName: (\S+)", block)
            terms = re.findall(r"^PackageLicense(?:Concluded|Declared): (.*)$", block, re.MULTILINE)
            folder = re.search(r"^\s*/src_dir/(\S+)/qt_attribution\.json$", block, re.MULTILINE)
            file = re.search(r"^\s*License file: (\S+)$", block, re.MULTILINE)
            notice = posixpath.normpath(f"{folder[1]}/{file[1]}") if folder and file else ""
            if name:
                parts.append(Part(name[1], " ".join(terms), notice))
    return parts


def texts_of(archive: Path, notices: set[str]) -> tuple[dict[str, bytes], dict[str, bytes]]:
    """The licence texts in an archive of Qt's source, which are in the folder LICENSES at its top, and those of `notices` that
    it has."""
    texts: dict[str, bytes] = {}
    found: dict[str, bytes] = {}
    with tarfile.open(archive, "r:xz") as source:
        for member in source:
            parts = member.name.split("/")
            # The top is called like qtbase-everywhere-src-6.12.1.
            place = "/".join([parts[0].split("-")[0], *parts[1:]])
            is_text = len(parts) == 3 and parts[1] == "LICENSES" and parts[2].endswith(".txt")
            if not member.isfile() or not (is_text or place in notices):
                continue
            content = source.extractfile(member)
            if content is not None:
                (texts if is_text else found)[parts[2] if is_text else place] = content.read()
    return texts, found


def licences(root: Path, system: str, qt: Path, sources: Path, folder: Path) -> None:
    """Fills `folder`, which must not exist."""
    if FOR_ALL_SYSTEMS not in (root / "THIRD-PARTY-LICENSES").read_text(encoding="utf-8"):
        raise BundleError("THIRD-PARTY-LICENSES is not for packages with their own Qt yet: run packaging/licenses/generate.py")
    lists = [path for path in sorted((qt / "sbom").glob("*.spdx")) if not path.name.endswith(".source.spdx")]
    contents = [path.read_text(encoding="utf-8") for path in lists]
    named, parts = named_licences(contents), parts_of(contents)
    if not named:
        raise BundleError(f"{qt / 'sbom'}: {len(lists)} lists, and no licence in them")
    texts: dict[str, bytes] = {}
    notices: dict[str, bytes] = {}
    for archive in sorted(sources.glob("*.tar.xz")):
        some, found = texts_of(archive, {part.notice for part in parts})
        texts.update(some)
        notices.update(found)
    # Some licences are not in the folder of all texts: then every part under one has to bring its own.
    under = {name: [part for part in parts if name in re.findall(r"[^\s()]+", part.terms)] for name in named}
    own = {name for name in named if under[name] and all(part.notice in notices for part in under[name])}
    general = {name for name in named if f"{name}.txt" in texts}
    missing = sorted(named - general - own)
    if missing:
        raise BundleError(f"no text for these licences of Qt: {', '.join(missing)}")
    (folder / "Qt" / "parts").mkdir(parents=True)
    # The LGPL adds to the GPL, so both go with it.
    for name in sorted(general | {"LGPL-3.0-only", "GPL-3.0-only"}):
        (folder / "Qt" / f"{name}.txt").write_bytes(texts[f"{name}.txt"])
    for path in lists:
        shutil.copyfile(path, folder / "Qt" / "parts" / path.name)
    for part in parts:
        if part.notice in notices:
            (folder / "Qt" / "parts" / f"{part.name}.txt").write_bytes(notices[part.notice])
    # A Windows without a program for files that have no ending would show nothing.
    shutil.copyfile(root / "LICENSE", folder / "LICENSE.txt")
    shutil.copyfile(root / "ADDITIONAL-PERMISSION", folder / "ADDITIONAL-PERMISSION.txt")
    shutil.copyfile(root / "THIRD-PARTY-LICENSES", folder / "THIRD-PARTY-LICENSES.txt")
    shutil.copyfile(root / "packaging" / system / "SOURCES.txt", folder / "SOURCES.txt")


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description="Parts of the packages that bring their own Qt.")
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("version")
    command = commands.add_parser("licences")
    command.add_argument("system", choices=("windows", "macos", "appimage"))
    for name in ("qt", "sources", "folder"):
        command.add_argument(name, type=Path)
    options = parser.parse_args(argv)
    try:
        if options.command == "version":
            values = version_values((ROOT / "Cargo.toml").read_text(encoding="utf-8"),
                                    (ROOT / "CHANGELOG.md").read_text(encoding="utf-8"))
            for name, value in values.items():
                print(f"{name}={value}")
        else:
            licences(ROOT, options.system, options.qt, options.sources, options.folder)
    except (BundleError, KeyError, OSError, tarfile.TarError) as error:
        print(f"bundle.py: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
