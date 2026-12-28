#!/usr/bin/env python3
"""What `mutants-core-report.py` counts as tested, as assertions.

The failure to prevent is a silent one: a night that tested part of what it was
given and says nothing. So each way a mutant can go untested is asserted to be
named or counted, and either to warn, when a sample was tested before the time
ran out, or to stop the report from saying `measured`.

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
SEED = "52097417898"


def mutant(name: str) -> dict:
    """`name` whole, or the line and column of one in `src/lib.rs`."""
    return {"name": name if ".rs:" in name else f"src/lib.rs:{name}: a mutant", "package": "sunrise-core"}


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

    def named(self, file: str, count: int) -> list[str]:
        return [f"{file}:{line}:1: a mutant" for line in range(count)]

    def night(self, given: list[str], tested: int, shards: int = 2):
        """`tested` of `given`, dealt out to the shards."""
        for k in range(shards):
            done = {name: CAUGHT for name in given[:tested][k::shards]}
            self.shard(k, given[k::shards], done)

    def shard(self, number: int, given: list[str], tested: dict[str, str], baseline: str = "Success"):
        outcomes = [{"scenario": "Baseline", "summary": baseline}]
        outcomes += [{"scenario": {"Mutant": mutant(n)}, "summary": s} for n, s in tested.items()]
        self.write(number, "mutants.json", [mutant(n) for n in given])
        self.write(number, "outcomes.json", {"seed": SEED, "outcomes": outcomes})

    def report(self, shards: int, result: str = "success") -> tuple[int, str, str, str]:
        """The exit code, the summary, the `measured` output and the annotations."""
        files = {n: os.path.join(self.dir, n) for n in ("GITHUB_STEP_SUMMARY", "GITHUB_OUTPUT")}
        for path in files.values():
            open(path, "w").close()
        argv = [sys.executable, SCRIPT, self.artifacts, "--shards", str(shards), "--result", result]
        ran = subprocess.run(argv, env=dict(os.environ, **files), capture_output=True, text=True)
        summary, output = (open(path).read() for path in files.values())
        return ran.returncode, summary, output, ran.stdout

    def passes(self, shards: int) -> tuple[str, str]:
        code, summary, output, said = self.report(shards)
        self.assertEqual((code, output), (0, "measured=true\n"), summary)
        self.assertNotIn("::error", said)
        return summary, said

    def fails(self, shards: int, result: str = "success") -> tuple[str, str]:
        code, summary, output, said = self.report(shards, result)
        self.assertEqual((code, output), (0, "measured=false\n"), summary)
        self.assertIn("::error", said)
        self.assertNotIn("::warning", said)
        return summary, said

    def test_every_mutant_tested(self):
        self.shard(0, ["1:1", "3:1"], {"1:1": CAUGHT, "3:1": MISSED})
        self.shard(1, ["2:1", "4:1"], {"2:1": TIMEOUT, "4:1": UNVIABLE})
        summary, said = self.passes(2)
        self.assertEqual(said, "")
        self.assertIn("Tested 4 of 4 mutants", summary)
        self.assertIn(f"shuffled with seed `{SEED}`", summary)
        self.assertIn("Caught 1, missed 1, timed out 1, did not build 1.", summary)
        self.assertIn("### Missed\n\n```\nsrc/lib.rs:3:1: a mutant\n```", summary)
        self.assertIn("### Timed out\n\n```\nsrc/lib.rs:2:1: a mutant\n```", summary)
        self.assertNotIn("Not tested", summary)

    def test_out_of_time_is_a_warning_with_the_numbers_and_the_files(self):
        """Survivors in it fail nothing either."""
        whole, most, few, none = (self.named(f"src/{f}.rs", 20) for f in ("whole", "most", "few", "none"))
        # 37 of 80, so a file with under 23% of its own is one with few.
        self.night(whole + most[:15] + few[:2] + most[15:] + few[2:] + none, 37)
        summary, said = self.passes(2)
        self.assertEqual(
            said,
            "::warning title=Changed core mutation::Out of time: 37 of 80 mutants of changed core lines were tested, "
            "a shuffled sample. Files with none tested: src/none.rs. With few: src/few.rs.\n",
        )
        self.assertIn("Tested 37 of 80 mutants", summary)
        self.assertIn("**43 were not tested.**", summary)
        rows = "| `src/none.rs` | 0 | 20 |\n| `src/few.rs` | 2 | 20 |\n| `src/most.rs` | 15 | 20 |\n\n"
        self.assertIn(rows, summary)
        self.assertNotIn("| `src/whole.rs`", summary)
        self.assertIn("### Not tested\n\n```\nsrc/few.rs:10:1: a mutant\n", summary)

    def test_the_warning_names_only_so_many_files(self):
        tested = self.named("src/a.rs", 20)
        self.night(tested + [f"src/{i:02}.rs:1:1: a mutant" for i in range(12)], 20)
        summary, said = self.passes(2)
        self.assertIn("src/09.rs and 2 more. With few: no file.", said)
        self.assertIn("| `src/11.rs` | 0 | 1 |", summary)

    def test_a_sample_too_small_to_count_fails(self):
        given = self.named("src/a.rs", 100)
        self.night(given, 19)
        summary, said = self.fails(2)
        self.assertIn("**Only 19 of 100 mutants were tested, and 20 is the least that counts.**", summary)
        self.assertIn("Only 19 of 100", said)
        self.night(given, 20)
        self.passes(2)

    def test_a_small_night_needs_half_of_what_it_was_given(self):
        for count, least in ((30, 15), (31, 16), (119, 60), (121, 60)):
            given = self.named("src/a.rs", count)
            with self.subTest(count):
                self.night(given, least - 1, shards=6)
                self.assertIn(f"Only {least - 1} of {count} mutants were tested, and {least} is", self.fails(6)[1])
                for tested in (least, count - 1):
                    self.night(given, tested, shards=6)
                    self.assertIn(f"::Out of time: {tested} of {count} mutants", self.passes(6)[1])

    def test_a_short_list_tested_whole_is_not_too_small(self):
        self.night(self.named("src/a.rs", 3), 3)
        self.assertEqual(self.passes(2)[1], "")

    def test_nothing_tested(self):
        self.night(self.named("src/a.rs", 100), 0)
        for result in ("success", "failure"):
            with self.subTest(result):
                self.assertIn("Only 0 of 100 mutants were tested", self.fails(2, result)[1])

    def test_a_shard_that_left_nothing_is_counted(self):
        """However much the others tested."""
        self.night(self.named("src/a.rs", 100), 100, shards=1)
        self.assertIn("**1 of 2 shards left no result, ", self.fails(2)[0])

    def test_no_shard_left_anything(self):
        self.assertIn("**2 of 2 shards left no result, ", self.fails(2, "failure")[0])

    def test_a_failed_shard_fails(self):
        """However much was tested, out of time or not."""
        for tested in (60, 100):
            self.night(self.named("src/a.rs", 100), tested)
            for result in ("failure", "cancelled", "skipped"):
                with self.subTest(tested=tested, result=result):
                    self.assertIn(f"ended in `{result}`", self.fails(2, result)[1])

    def test_a_failed_build_fails(self):
        """Its shard has a baseline and nothing more; the other tested all it had."""
        self.shard(0, ["1:1"], {}, baseline="Failure")
        self.shard(1, self.named("src/a.rs", 50), {n: CAUGHT for n in self.named("src/a.rs", 50)})
        summary, _ = self.fails(2, "failure")
        self.assertIn("Tested 50 of 51 mutants", summary)

    def test_a_shard_killed_before_its_first_outcome_tested_nothing(self):
        self.write(0, "mutants.json", [mutant("1:1")])
        self.assertIn("Tested 0 of 1 mutants", self.fails(1, "failure")[0])

    def test_a_shard_given_nothing(self):
        self.shard(0, ["1:1"], {"1:1": CAUGHT})
        self.write(1, "revision.json", {"sha": "0" * 40})
        self.assertIn("Tested 1 of 1 mutants", self.passes(2)[0])

    def test_where_the_artifact_puts_the_files_does_not_matter(self):
        self.write(0, "mutants.out/mutants.json", [mutant("1:1")])
        self.write(0, "mutants.out/outcomes.json", {"seed": SEED, "outcomes": [{"scenario": {"Mutant": mutant("1:1")}, "summary": CAUGHT}]})
        self.passes(1)

    def test_what_it_cannot_read_is_not_a_report(self):
        cases = {
            "a verdict it does not know": lambda: self.shard(0, ["1:1"], {"1:1": "Success"}),
            "a mutant the shard was not given": lambda: self.shard(0, ["1:1"], {"2:1": CAUGHT}),
            "outcomes and no list of mutants": lambda: self.write(1, "outcomes.json", {"outcomes": []}),
            "an artifact with no file it knows": lambda: self.write(2, "other.json", {}),
            "shards with different seeds": lambda: (self.shard(0, [], {}), self.write(1, "mutants.json", []),
                self.write(1, "outcomes.json", {"seed": "other", "outcomes": []})),
            "a changed format": lambda: self.write(3, "mutants.json", [{"title": "a mutant"}]),
        }
        for why, write in cases.items():
            with self.subTest(why):
                subprocess.run(["rm", "-rf", self.artifacts], check=True)
                write()
                self.assertEqual(self.report(6)[:3], (2, "", ""))

    def test_more_shards_than_expected(self):
        self.shard(0, ["1:1"], {"1:1": CAUGHT})
        self.shard(1, ["2:1"], {"2:1": CAUGHT})
        self.assertEqual(self.report(1)[0], 2)


class TheWorkflow(unittest.TestCase):
    def test_the_job_fails_on_the_output_the_report_writes(self):
        with open(WORKFLOW) as f:
            job = f.read().split("\n  mutants-core-changed-report:\n")[1].split("\n\n  ")[0]
        self.assertIn("MEASURED: ${{ steps.report.outputs.measured }}\n        run: test \"$MEASURED\" = true", job)

    def test_the_matrix_and_the_report_agree(self):
        with open(WORKFLOW) as f:
            text = f.read()
        matrix = re.search(r"^        shard: \[(.+)\]$", text, re.M)[1].split(", ")
        expected = int(re.search(r"mutants-core-report\.py outcomes --shards (\d+)", text)[1])
        self.assertEqual(matrix, [f"{i}/{expected}" for i in range(expected)])


if __name__ == "__main__":
    unittest.main()
