#!/usr/bin/env python3
"""When `mise run apple-preflight` warns that CI builds with another Xcode.

The warning reads CI's Xcode major out of ci.yml's `runs-on: macos-N` labels
with a `sed`, so its failure mode is silent: a label written another way, and
it never warns again. One case therefore reads this repository's own ci.yml.

The cases run the task's script from mise.toml, with `uname` and `xcodebuild`
on PATH answering for a Mac, so they need neither. Run it directly:
`python3 .github/scripts/test_apple_preflight.py`.
"""

from __future__ import annotations

import os
import subprocess
import tempfile
import tomllib
import unittest

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..")


def workflow(*runners: str) -> str:
    return "jobs:\n" + "".join(f"  j{i}:\n    runs-on: {r}\n" for i, r in enumerate(runners))


class WarnsAboutAnotherXcode(unittest.TestCase):
    def setUp(self):
        with open(os.path.join(ROOT, "mise.toml"), "rb") as f:
            self.script = tomllib.load(f)["tasks"]["apple-preflight"]["run"]

    def preflight(self, xcode: str, ci: str) -> str:
        """The task's stderr, on a Mac with `xcode`; it has to succeed."""
        with tempfile.TemporaryDirectory() as tmp:
            os.makedirs(os.path.join(tmp, ".github", "workflows"))
            with open(os.path.join(tmp, ".github", "workflows", "ci.yml"), "w") as f:
                f.write(ci)
            for name, says in {"uname": "Darwin", "xcodebuild": f"Xcode {xcode}\\nBuild version 1A1"}.items():
                path = os.path.join(tmp, name)
                with open(path, "w") as f:
                    f.write(f"#!/bin/sh\nprintf '{says}\\n'\n")
                os.chmod(path, 0o755)
            env = dict(os.environ, PATH=tmp + os.pathsep + os.environ["PATH"], usage_need="")
            ran = subprocess.run(["bash", "-c", self.script], cwd=tmp, env=env, capture_output=True, text=True)
        self.assertEqual(ran.returncode, 0, ran.stderr)
        return ran.stderr

    def test_another_major_warns_and_names_both(self):
        said = self.preflight("27.1", workflow("ubuntu-latest", "macos-26"))
        self.assertIn("warning: this machine builds with Xcode 27 and CI with Xcode 26", said)

    def test_the_same_major_is_silent(self):
        self.assertEqual(self.preflight("26.4.1", workflow("ubuntu-latest", "macos-26")), "")

    def test_the_newest_of_several_labels_counts(self):
        self.assertEqual(self.preflight("26.0", workflow("macos-26", "macos-15")), "")

    def test_no_numbered_label_is_silent(self):
        self.assertEqual(self.preflight("26.0", workflow("ubuntu-latest", "macos-latest")), "")

    def test_this_repositorys_workflow_names_a_major(self):
        with open(os.path.join(ROOT, ".github", "workflows", "ci.yml")) as f:
            said = self.preflight("1.0", f.read())
        self.assertRegex(said, r"warning: .* and CI with Xcode \d+;")


if __name__ == "__main__":
    unittest.main()
