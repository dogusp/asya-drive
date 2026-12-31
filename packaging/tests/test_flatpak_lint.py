# SPDX-License-Identifier: GPL-3.0-or-later
"""Tests of flatpak_lint.py: which findings of Flathub's linter pass."""

import contextlib
import io
import json
import sys
import tempfile
import unittest
import urllib.error
from pathlib import Path
from unittest import mock

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
import flatpak_lint  # noqa: E402

UNRELEASED = ["appstream-failed-validation"]
NO_RELEASE = "E:io.github.dogusp.AsyaDrive.metainfo.xml:releases-info-missing This component is missing"


class Judging(unittest.TestCase):
    def judge(self, text: str) -> int:
        with tempfile.TemporaryDirectory() as folder, contextlib.redirect_stdout(io.StringIO()):
            path = Path(folder) / "report"
            path.write_text(text)
            return flatpak_lint.main("repo", str(path))

    def report(self, errors: list[str], *appstream: str) -> int:
        return self.judge("the linter ran\n" + json.dumps({"errors": errors, "appstream": appstream}))

    def test_known_findings_pass_and_others_fail(self) -> None:
        # What it said of 1.0.0's.
        self.assertEqual(self.report(["appid-url-not-reachable",
                                      "appstream-external-screenshot-url",
                                      "appstream-screenshots-not-mirrored-in-ostree"]), 0)
        self.assertEqual(self.report(["metainfo-missing-screenshots"]), 1)
        self.assertEqual(self.report(["appid-url-not-reachable", "finish-args-host"]), 1)

    def test_what_a_release_brings_may_be_missing_before_the_first(self) -> None:
        self.assertEqual(self.report(UNRELEASED, NO_RELEASE), 0)

    def test_after_the_first_release_it_may_not(self) -> None:
        for finding in UNRELEASED:
            self.assertEqual(self.report([finding]), 1, finding)

    def test_another_fault_of_the_metainfo_is_not_hidden_by_the_missing_release(self) -> None:
        other = "E:io.github.dogusp.AsyaDrive.metainfo.xml:url-invalid-type An address is wrong"
        self.assertEqual(self.report(UNRELEASED, NO_RELEASE, other), 1)

    def test_the_pictures_may_be_missing_only_until_the_tag_is_there(self) -> None:
        report = json.dumps({"errors": ["appstream-missing-screenshots"]})

        def judged(answer: object, version: str) -> int:
            with tempfile.TemporaryDirectory() as folder, contextlib.redirect_stdout(io.StringIO()), \
                    mock.patch("urllib.request.urlopen", side_effect=[answer]) as asked:
                path = Path(folder) / "report"
                path.write_text(report)
                result = flatpak_lint.main("repo", str(path), version)
                if version:
                    self.assertTrue(asked.call_args.args[0].endswith("/v1.1.0"))
                return result

        def refused(code: int) -> urllib.error.HTTPError:
            return urllib.error.HTTPError("", code, "", None, None)

        self.assertEqual(judged(refused(404), "1.1.0"), 0)
        self.assertEqual(judged(mock.MagicMock(), "1.1.0"), 1, "the tag is there")
        self.assertEqual(judged(refused(500), "1.1.0"), 1)
        self.assertEqual(judged(urllib.error.URLError("no network"), "1.1.0"), 1)
        self.assertEqual(judged(refused(404), ""), 1, "nobody said which version")

    def test_nothing_to_say_passes_and_a_crash_does_not(self) -> None:
        self.assertEqual(self.judge("the linter ran\n"), 0)
        self.assertEqual(self.judge("Traceback (most recent call last):\n"), 1)


if __name__ == "__main__":
    unittest.main()
