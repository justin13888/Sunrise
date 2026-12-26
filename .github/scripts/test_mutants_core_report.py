#!/usr/bin/env python3
"""What `mutants-core-report.py` counts as tested, as assertions.

The failure to prevent is a silent one: a night that tested half of what it was
given and is green. So each way a mutant can go untested is asserted to be named
or counted, and to stop the report from saying `complete`.

The cases run the script as the workflow does, over artifacts they write. Run it
directly: `python3 .github/scripts/test_mutants_core_report.py`.
"""

from __future__ import annotations

import json
import os
import re
import subprocess
import sys
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
SCRIPT = os.path.join(HERE, "mutants-core-report.py")
WORKFLOW = os.path.join(HERE, "..", "workflows", "ci.yml")

CAUGHT, MISSED, TIMEOUT, UNVIABLE = "CaughtMutant", "MissedMutant", "Timeout", "Unviable"


def mutant(name: str) -> dict:
    return {"name": f"src/lib.rs:{name}: a mutant", "package": "sunrise-core"}


class Report(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.dir = tmp.name
        self.artifacts = os.path.join(self.dir, "outcomes")

    def write(self, shard: int, path: str, value: object):
        path = os.path.join(self.artifacts, f"core-changed-{shard}", path)
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "w") as f:
            json.dump(value, f)

    def shard(self, number: int, given: list[str], tested: dict[str, str], baseline: str = "Success"):
        outcomes = [{"scenario": "Baseline", "summary": baseline}]
        outcomes += [{"scenario": {"Mutant": mutant(n)}, "summary": s} for n, s in tested.items()]
        self.write(number, "mutants.json", [mutant(n) for n in given])
        self.write(number, "outcomes.json", {"outcomes": outcomes, "end_time": None})

    def report(self, shards: int, result: str = "success") -> tuple[int, str, str]:
        """The exit code, the summary and the `complete` output."""
        files = {n: os.path.join(self.dir, n) for n in ("GITHUB_STEP_SUMMARY", "GITHUB_OUTPUT")}
        for path in files.values():
            open(path, "w").close()
        argv = [sys.executable, SCRIPT, self.artifacts, "--shards", str(shards), "--result", result]
        ran = subprocess.run(argv, env=dict(os.environ, **files), capture_output=True, text=True)
        summary, output = (open(path).read() for path in files.values())
        return ran.returncode, summary, output

    def assert_complete(self, want: bool, shards: int, result: str = "success") -> str:
        code, summary, output = self.report(shards, result)
        self.assertEqual(code, 0)
        self.assertEqual(output, f"complete={'true' if want else 'false'}\n", summary)
        return summary

    def test_every_mutant_tested(self):
        self.shard(0, ["1:1", "3:1"], {"1:1": CAUGHT, "3:1": MISSED})
        self.shard(1, ["2:1", "4:1"], {"2:1": TIMEOUT, "4:1": UNVIABLE})
        summary = self.assert_complete(True, 2)
        self.assertIn("Tested 4 of 4 mutants", summary)
        self.assertIn("Caught 1, missed 1, timed out 1, did not build 1.", summary)
        self.assertIn("### Missed\n\n```\nsrc/lib.rs:3:1: a mutant\n```", summary)
        self.assertIn("### Timed out\n\n```\nsrc/lib.rs:2:1: a mutant\n```", summary)
        self.assertNotIn("Not tested", summary)

    def test_a_shard_cut_short_names_what_it_left(self):
        self.shard(0, ["1:1", "3:1", "5:1"], {"1:1": CAUGHT})
        self.shard(1, ["2:1"], {"2:1": CAUGHT})
        summary = self.assert_complete(False, 2)
        self.assertIn("Tested 2 of 4 mutants", summary)
        self.assertIn("**2 were not tested.**", summary)
        self.assertIn("### Not tested\n\n```\nsrc/lib.rs:3:1: a mutant\nsrc/lib.rs:5:1: a mutant\n```", summary)

    def test_a_shard_that_left_nothing_is_counted(self):
        self.shard(0, ["1:1"], {"1:1": CAUGHT})
        self.assertIn("**1 of 2 shards left no result**", self.assert_complete(False, 2))

    def test_no_shard_left_anything(self):
        self.assertIn("**2 of 2 shards left no result**", self.assert_complete(False, 2, "failure"))

    def test_a_failed_shard_is_not_complete(self):
        for result in ("failure", "cancelled", "skipped"):
            with self.subTest(result):
                self.shard(0, ["1:1"], {"1:1": CAUGHT})
                self.assertIn(f"`{result}`", self.assert_complete(False, 1, result))

    def test_a_shard_whose_unmutated_tests_failed_tested_nothing(self):
        self.shard(0, ["1:1"], {}, baseline="Failure")
        self.assertIn("Tested 0 of 1 mutants", self.assert_complete(False, 1, "failure"))

    def test_a_shard_killed_before_its_first_outcome_tested_nothing(self):
        self.write(0, "mutants.json", [mutant("1:1")])
        self.assertIn("Tested 0 of 1 mutants", self.assert_complete(False, 1, "failure"))

    def test_a_shard_given_nothing(self):
        self.shard(0, ["1:1"], {"1:1": CAUGHT})
        self.write(1, "revision.json", {"sha": "0" * 40})
        self.assertIn("Tested 1 of 1 mutants", self.assert_complete(True, 2))

    def test_where_the_artifact_puts_the_files_does_not_matter(self):
        self.write(0, "mutants.out/mutants.json", [mutant("1:1")])
        self.write(0, "mutants.out/outcomes.json", {"outcomes": [{"scenario": {"Mutant": mutant("1:1")}, "summary": CAUGHT}]})
        self.assert_complete(True, 1)

    def test_what_it_cannot_read_is_not_a_report(self):
        cases = {
            "a verdict it does not know": lambda: self.shard(0, ["1:1"], {"1:1": "Success"}),
            "a mutant the shard was not given": lambda: self.shard(0, ["1:1"], {"2:1": CAUGHT}),
            "outcomes and no list of mutants": lambda: self.write(1, "outcomes.json", {"outcomes": []}),
            "an artifact with no file it knows": lambda: self.write(2, "other.json", {}),
            "a changed format": lambda: self.write(3, "mutants.json", [{"title": "a mutant"}]),
        }
        for why, write in cases.items():
            with self.subTest(why):
                subprocess.run(["rm", "-rf", self.artifacts], check=True)
                write()
                self.assertEqual(self.report(6), (2, "", ""))

    def test_more_shards_than_expected(self):
        self.shard(0, ["1:1"], {"1:1": CAUGHT})
        self.shard(1, ["2:1"], {"2:1": CAUGHT})
        self.assertEqual(self.report(1)[0], 2)


class CountsTheWorkflowsShards(unittest.TestCase):
    def test_the_matrix_and_the_report_agree(self):
        with open(WORKFLOW) as f:
            text = f.read()
        matrix = re.search(r"^        shard: \[(.+)\]$", text, re.M)[1].split(", ")
        expected = int(re.search(r"mutants-core-report\.py outcomes --shards (\d+)", text)[1])
        self.assertEqual(matrix, [f"{i}/{expected}" for i in range(expected)])


if __name__ == "__main__":
    unittest.main()
