# SPDX-License-Identifier: GPL-3.0-or-later
"""No workflow runs for a pull request: nobody else's code runs before the owner has read and taken it (CLAUDE.md).

    python3 -I -m unittest discover -s .github/scripts -p 'test_*.py' -v
"""

from __future__ import annotations

import re
import unittest
from pathlib import Path

WORKFLOWS = Path(__file__).resolve().parents[1] / "workflows"
# As a key, in a list or alone after `on:`, with or without quotes; a comment may speak of it.
REFUSED = re.compile(r"\b(pull_request(_target|_review|_review_comment)?|issue_comment|workflow_run)\b")


def refused(text: str) -> list[str]:
    """The lines of a workflow that name a trigger with which somebody else could start it."""
    lines = (line.split(" #")[0] for line in text.splitlines() if not line.lstrip().startswith("#"))
    return [line for line in lines if REFUSED.search(line)]


class Triggers(unittest.TestCase):
    def test_no_workflow_starts_for_a_pull_request(self) -> None:
        workflows = sorted(WORKFLOWS.glob("*.y*ml"))
        self.assertTrue(workflows)
        for workflow in workflows:
            with self.subTest(workflow.name):
                self.assertEqual(refused(workflow.read_text(encoding="utf-8")), [])

    def test_only_the_build_for_macos_goes_to_the_owners_machine(self) -> None:
        there = [
            (workflow.name, line.strip())
            for workflow in sorted(WORKFLOWS.glob("*.y*ml"))
            for line in workflow.read_text(encoding="utf-8").splitlines()
            if re.search(r"OWN_MACHINES|self-hosted", line) and not line.lstrip().startswith("#")
        ]
        self.assertEqual(
            there, [("installers.yml", "runs-on: ${{ fromJSON(vars.OWN_MACHINES || '{}')['macos-26'] || 'macos-26' }}")]
        )

    def test_every_way_to_write_it_is_found(self) -> None:
        for text in ("on:\n  pull_request:\n", "on: pull_request", "on: [push, pull_request_target]", "on:\n  - 'workflow_run'"):
            with self.subTest(text):
                self.assertEqual(len(refused(text)), 1)
        self.assertEqual(refused("on:\n  # Not on pull_request.\n  push: # not pull_request\n"), [])


if __name__ == "__main__":
    unittest.main()
