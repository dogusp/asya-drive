#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Judges the output of Flathub's linter: every finding fails, except those listed here with what
settles them. Usage: flatpak_lint.py manifest|repo FILE [VERSION]"""

from __future__ import annotations

import json
import sys
import urllib.error
import urllib.request
from pathlib import Path

# The Flatpak is offered on GitHub and not at Flathub (the owner, 2026-12-31), so what only Flathub asks for is not wanted.
EXPECTED = {
    "finish-args-home-filesystem-access":
        "sync folders are anywhere in home (ARCHITECTURE §9)",
    "appid-url-not-reachable":
        "the linter looks for github.com/dogusp/asyadrive, and the repository is asya-drive; "
        "only Flathub asks for that",
    "appstream-screenshots-not-mirrored-in-ostree":
        "the mirror is Flathub's own",
    "appstream-external-screenshot-url":
        "the same mirror: the pictures are read from this repository",
}

# This holds only while nothing has been released: from the first version on it fails.
UNRELEASED = {
    "appstream-failed-validation":
        "the metainfo lists no release, as there is none yet; `package.py bump` writes the first",
}

# The metainfo shows the pictures as the version's tag has them, and the commit of a release is built before it is tagged.
# This holds only until the tag is there: the release itself is built from it.
UNTAGGED = {
    "appstream-missing-screenshots":
        "the pictures are read from the version's tag, which isn't there yet",
}
TAG = "https://github.com/dogusp/asya-drive/releases/tag/v"


def is_untagged(version: str) -> bool:
    """Whether GitHub says that this version has no tag. Without an answer it isn't known, and nothing is excused."""
    try:
        with urllib.request.urlopen(TAG + version, timeout=30):
            return False
    except urllib.error.HTTPError as error:
        return error.code == 404
    except OSError:
        return False


def expected(report: dict[str, list[str]], version: str = "") -> dict[str, str]:
    """What may be found in this report. That nothing was released is what appstreamcli says itself,
    and then it may say nothing else."""
    if version and UNTAGGED.keys() & {*report.get("errors", [])} and is_untagged(version):
        return expected(report) | UNTAGGED
    complaints = report.get("appstream", [])
    if complaints and all(":releases-info-missing " in complaint for complaint in complaints):
        return EXPECTED | UNRELEASED
    return EXPECTED


def main(kind: str, path: str, version: str = "") -> int:
    text = Path(path).read_text()
    start = text.find("{")
    if start < 0:
        # The linter prints nothing at all when it has nothing to say, but it says which tool ran.
        print(text)
        clean = "Traceback" not in text and "error" not in text.lower()
        print(f"{kind}: " + ("no findings" if clean else "the linter did not run"))
        return 0 if clean else 1
    report = json.JSONDecoder().raw_decode(text[start:])[0]
    print(json.dumps(report, indent=1))
    findings = [*report.get("errors", []), *report.get("warnings", [])]
    known = expected(report, version)
    unexpected = [finding for finding in findings if finding not in known]
    for finding in findings:
        print(f"{'expected' if finding in known else 'FAIL'}: {finding}: "
              f"{known.get(finding, 'not a known finding')}")
    return 1 if unexpected else 0


if __name__ == "__main__":
    sys.exit(main(*sys.argv[1:]))
