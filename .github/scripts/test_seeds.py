# SPDX-License-Identifier: GPL-3.0-or-later
"""The property tests take the same courses in every run for a push, and others every night (docs/DEVELOPMENT.md).

    python3 -I -m unittest discover -s .github/scripts -p 'test_*.py' -v
"""

from __future__ import annotations

import re
import unittest
from pathlib import Path

WORKFLOWS = Path(__file__).resolve().parents[1] / "workflows"
SEED = "PROPTEST_RNG_SEED: ${{ github.event_name == 'schedule' && github.run_number || 1 }}"


def lines(workflow: Path) -> list[str]:
    """The lines of a workflow without its comments."""
    text = workflow.read_text(encoding="utf-8")
    return [line.strip() for line in text.splitlines() if not line.lstrip().startswith("#")]


class Seeds(unittest.TestCase):
    def test_whoever_runs_the_tests_says_which_courses(self) -> None:
        testing = [path for path in sorted(WORKFLOWS.glob("*.y*ml")) if any("cargo test" in line for line in lines(path))]
        self.assertEqual([path.name for path in testing], ["ci.yml", "ports.yml"])
        for workflow in testing:
            with self.subTest(workflow.name):
                there = lines(workflow)
                self.assertEqual([line for line in there if "PROPTEST" in line], [SEED])
                self.assertIn("schedule:", there)

    def test_a_push_does_not_cut_off_the_night(self) -> None:
        for name in ("ci.yml", "ports.yml"):
            with self.subTest(name):
                groups = [line for line in lines(WORKFLOWS / name) if re.match(r"group:", line)]
                self.assertEqual(groups, [f"group: {name.split('.')[0]}-${{{{ github.event_name }}}}-${{{{ github.ref }}}}"])


if __name__ == "__main__":
    unittest.main()
