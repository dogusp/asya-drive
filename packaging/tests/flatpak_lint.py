#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Judges the output of Flathub's linter: every finding fails, except those listed here with what
settles them. Usage: flatpak_lint.py manifest|repo FILE"""

from __future__ import annotations

import json
import sys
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
    "metainfo-missing-screenshots":
        "they come with the first release that has the Flatpak (packaging/README.md)",
}

# This holds only while nothing has been released: from the first version on it fails.
UNRELEASED = {
    "appstream-failed-validation":
        "the metainfo lists no release, as there is none yet; `package.py bump` writes the first",
}


def expected(report: dict[str, list[str]]) -> dict[str, str]:
    """What may be found in this report. That nothing was released is what appstreamcli says itself,
    and then it may say nothing else."""
    complaints = report.get("appstream", [])
    if complaints and all(":releases-info-missing " in complaint for complaint in complaints):
        return EXPECTED | UNRELEASED
    return EXPECTED


def main(kind: str, path: str) -> int:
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
    known = expected(report)
    unexpected = [finding for finding in findings if finding not in known]
    for finding in findings:
        print(f"{'expected' if finding in known else 'FAIL'}: {finding}: "
              f"{known.get(finding, 'not a known finding')}")
    return 1 if unexpected else 0


if __name__ == "__main__":
    sys.exit(main(*sys.argv[1:]))
