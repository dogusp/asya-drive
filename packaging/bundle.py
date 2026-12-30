#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""What the builds of the .exe and the .dmg have in common (packaging/windows/build.sh, packaging/macos/build.sh).

    bundle.py version                               the version in the forms they need, one `name=value` a line
    bundle.py licences <windows|macos> <Qt> <sources> <folder>
                                                    fills <folder> with every licence text and notice of the package

<Qt> is the unpacked Qt that is built with, <sources> the folder with the archives of its source
(.github/ports/qt.sh). The second form stops when a part of Qt has a licence without a text: a package without one
must not go out.

Tests: python3 -I -m unittest discover -s packaging/tests -p 'test_*.py'
"""

from __future__ import annotations

import argparse
import re
import shutil
import sys
import tarfile
from pathlib import Path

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


def texts_of(archive: Path) -> dict[str, bytes]:
    """The licence texts in an archive of Qt's source: the folder LICENSES at its top."""
    texts: dict[str, bytes] = {}
    with tarfile.open(archive, "r:xz") as source:
        for member in source:
            parts = member.name.split("/")
            if len(parts) == 3 and parts[1] == "LICENSES" and parts[2].endswith(".txt") and member.isfile():
                content = source.extractfile(member)
                if content is not None:
                    texts[parts[2]] = content.read()
    return texts


def licences(root: Path, system: str, qt: Path, sources: Path, folder: Path) -> None:
    """Fills `folder`, which must not exist."""
    if FOR_ALL_SYSTEMS not in (root / "THIRD-PARTY-LICENSES").read_text(encoding="utf-8"):
        raise BundleError("THIRD-PARTY-LICENSES is not for Windows and macOS yet: run packaging/licenses/generate.py")
    lists = [path for path in sorted((qt / "sbom").glob("*.spdx")) if not path.name.endswith(".source.spdx")]
    named = named_licences([path.read_text(encoding="utf-8") for path in lists])
    if not named:
        raise BundleError(f"{qt / 'sbom'}: {len(lists)} lists, and no licence in them")
    texts: dict[str, bytes] = {}
    for archive in sorted(sources.glob("*.tar.xz")):
        texts.update(texts_of(archive))
    missing = sorted(name for name in named if f"{name}.txt" not in texts)
    if missing:
        raise BundleError(f"no text for these licences of Qt: {', '.join(missing)}")
    (folder / "Qt" / "parts").mkdir(parents=True)
    # The LGPL adds to the GPL, so both go with it.
    for name in sorted(named | {"LGPL-3.0-only", "GPL-3.0-only"}):
        (folder / "Qt" / f"{name}.txt").write_bytes(texts[f"{name}.txt"])
    for path in lists:
        shutil.copyfile(path, folder / "Qt" / "parts" / path.name)
    # A Windows without a program for files that have no ending would show nothing.
    shutil.copyfile(root / "LICENSE", folder / "LICENSE.txt")
    shutil.copyfile(root / "ADDITIONAL-PERMISSION", folder / "ADDITIONAL-PERMISSION.txt")
    shutil.copyfile(root / "THIRD-PARTY-LICENSES", folder / "THIRD-PARTY-LICENSES.txt")
    shutil.copyfile(root / "packaging" / system / "SOURCES.txt", folder / "SOURCES.txt")


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description="Parts of the packages for Windows and macOS.")
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("version")
    command = commands.add_parser("licences")
    command.add_argument("system", choices=("windows", "macos"))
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
