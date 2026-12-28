#!/usr/bin/env python3
"""What `mutants-sample.py` runs, in which order, and what it keeps, as assertions.

The failures to prevent are silent: a cut-short night that always tests the same
files, and a mutant that is neither tested nor named. The cases run the script as
the `mutants-shard` action does, with a script for `cargo` that lists, shards and
records as cargo-mutants does. Run it directly:
`python3 .github/scripts/test_mutants_sample.py`.
"""

from __future__ import annotations

import json
import os
import subprocess
import sys
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
SCRIPT = os.path.join(HERE, "mutants-sample.py")
LIMIT = os.path.join(HERE, "mutants-limit.py")

# cargo-mutants as the script sees it. It tests its shard in source order and
# writes each outcome down as it comes. `HANG_AFTER` outcomes over all batches it
# waits for ever, until SIGINT ends it.
CARGO = """
import json, os, sys, time
argv = sys.argv[1:]
option = lambda name: argv[argv.index(name) + 1] if name in argv else None
mutants = [{"name": f"src/{i // 10:02}.rs:{i}:1: a mutant", "diff": "long"} for i in range(int(os.environ["MUTANTS"]))]
if "--list" in argv:
    print(json.dumps(mutants))
    sys.exit(int(os.environ.get("LIST_RC", 0)))
with open("calls", "a") as f:
    print(json.dumps(argv), file=f)
k, n = map(int, option("--shard").split("/"))
assert option("--sharding") == "round-robin"
out = os.path.join(option("--output"), "mutants.out")
os.makedirs(out)
outcomes = []
if option("--baseline") != "skip":
    phases = [{"phase": "Build", "duration": 100.5}, {"phase": "Test", "duration": 200.1}]
    outcomes.append({"scenario": "Baseline", "summary": "Success", "phase_results": phases})
mine = mutants[k::n]
if os.environ.get("SKIPS_ONE"):
    mine = mine[1:]
for mutant in mine:
    outcomes.append({"scenario": {"Mutant": mutant}, "summary": "CaughtMutant"})
    json.dump({"outcomes": outcomes}, open(os.path.join(out, "outcomes.json"), "w"))
    with open("tested", "a") as f:
        print(mutant["name"], file=f)
    if len(open("tested").readlines()) == int(os.environ.get("HANG_AFTER", 0)):
        time.sleep(600)
sys.exit(int(os.environ.get("RC", 0)))
"""
CONFIG = "timeout_multiplier = 5.0\nminimum_test_timeout = 120\nbuild_timeout_multiplier = 5.0\n"


class Sample(unittest.TestCase):
    def workdir(self) -> str:
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        os.mkdir(os.path.join(tmp.name, ".cargo"))
        with open(os.path.join(tmp.name, ".cargo", "mutants.toml"), "w") as f:
            f.write(CONFIG)
        with open(os.path.join(tmp.name, "cargo.py"), "w") as f:
            f.write(CARGO)
        return tmp.name

    def run_shard(self, mutants: int, seed: str = "1", shard: str = "0/1", limit: str = "", **env: str):
        self.dir = self.workdir()
        limited = [LIMIT, limit] if limit else []
        argv = [sys.executable, *limited, SCRIPT, seed, shard, "out", sys.executable, "cargo.py", "mutants", "-p", "x"]
        env = {**os.environ, "MUTANTS": str(mutants), **env}
        return subprocess.run(argv, cwd=self.dir, env=env, capture_output=True, text=True, timeout=120)

    def out(self, name: str) -> object:
        with open(os.path.join(self.dir, "out", "mutants.out", name)) as f:
            return json.load(f)

    def given(self) -> list[str]:
        return [mutant["name"] for mutant in self.out("mutants.json")]

    def reached(self) -> list[str]:
        scenarios = [o["scenario"] for o in self.out("outcomes.json")["outcomes"]]
        return [s["Mutant"]["name"] for s in scenarios if s != "Baseline"]

    def calls(self) -> list[list[str]]:
        with open(os.path.join(self.dir, "calls")) as f:
            return [json.loads(line) for line in f]

    def test_the_shards_test_every_mutant_once(self):
        for mutants in (1, 7, 100, 125):
            with self.subTest(mutants):
                every = []
                for k in range(6):
                    ran = self.run_shard(mutants, shard=f"{k}/6")
                    self.assertEqual(ran.returncode, 0, ran.stdout + ran.stderr)
                    if os.path.exists(os.path.join(self.dir, "out")):
                        self.assertEqual(self.reached(), self.given())
                        every.append(self.reached())
                self.assertEqual(len(sum(every, [])), mutants)
                self.assertEqual(len(set(sum(every, []))), mutants)
                self.assertLessEqual(max(map(len, every)) - min(map(len, every)), 3)

    def test_the_seed_fixes_the_order_and_is_printed(self):
        orders = []
        for seed in ("1", "1", "2"):
            self.assertIn(f"with seed {seed};", self.run_shard(200, seed).stdout)
            self.assertEqual(self.out("outcomes.json")["seed"], seed)
            orders.append(self.reached())
        self.assertEqual(orders[0], orders[1])
        self.assertNotEqual(orders[0], orders[2])
        self.assertNotEqual(orders[0], sorted(orders[0]))

    def test_the_first_mutants_tested_come_from_the_whole_list(self):
        """200 mutants in 20 files: a batch of ten has one from every other file."""
        self.run_shard(200)
        files = [name.split(":")[0] for name in self.reached()[:10]]
        self.assertEqual(len(set(files)), 10)
        self.assertLess(files[0], "src/02.rs")
        self.assertGreater(files[-1], "src/17.rs")

    def test_only_the_first_batch_runs_the_unmutated_tests(self):
        self.run_shard(30)
        first, *later = self.calls()
        self.assertNotIn("--baseline", first)
        self.assertEqual(len(later), 2)
        for call in later:
            self.assertEqual(call[3:9], ["--baseline", "skip", "--timeout", "1001", "--build-timeout", "503"])

    def test_the_limit_keeps_what_was_tested(self):
        """In the batch it cut short and in those before."""
        ran = self.run_shard(40, limit="5s", HANG_AFTER="13")
        self.assertEqual(ran.returncode, 124, ran.stdout + ran.stderr)
        self.assertEqual(len(self.given()), 40)
        self.assertEqual(self.reached(), self.given()[:13])
        self.assertEqual(len(self.calls()), 2)

    def test_survivors_and_timeouts_are_a_measurement(self):
        for rc in ("2", "3"):
            with self.subTest(rc):
                self.assertEqual(self.run_shard(20, RC=rc).returncode, 0)
                self.assertEqual(len(self.reached()), 20)

    def test_a_run_that_broke_is_not_one_cut_short(self):
        """4 is a build or a test that failed without a mutant."""
        self.assertEqual(self.run_shard(20, RC="4").returncode, 4)
        self.assertEqual(len(self.calls()), 1)
        self.assertEqual(self.run_shard(20, LIST_RC="1").returncode, 1)

    def test_a_mutant_left_out_is_an_error(self):
        ran = self.run_shard(20, SKIPS_ONE="1")
        self.assertEqual(ran.returncode, 1)
        self.assertIn("::error::", ran.stdout)

    def test_nothing_to_mutate(self):
        self.assertEqual(self.run_shard(0, shard="0/6").returncode, 0)
        self.assertFalse(os.path.exists(os.path.join(self.dir, "out")))

    def test_a_shard_it_cannot_read(self):
        self.assertEqual(self.run_shard(1, shard="1").returncode, 2)


if __name__ == "__main__":
    unittest.main()
