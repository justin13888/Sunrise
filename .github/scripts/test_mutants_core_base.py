#!/usr/bin/env python3
"""Which commit `mutants-core-base.py` compares `sunrise-core` with, as assertions.

The script's failure mode is silent: a base that is too new leaves commits no
nightly ever mutates, and every job still goes green. So each way a nightly can
end without testing its lines is asserted to be passed over.

The cases run the script as the workflow does, in a temporary git repository
with a `gh` on PATH that answers from fixtures. Two more read this repository's
ci.yml, because the script finds the jobs by name. Run it directly:
`python3 .github/scripts/test_mutants_core_base.py`.
"""

from __future__ import annotations

import importlib.util
import json
import os
import re
import subprocess
import sys
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
SCRIPT = os.path.join(HERE, "mutants-core-base.py")
WORKFLOW = os.path.join(HERE, "..", "workflows", "ci.yml")

SPEC = importlib.util.spec_from_file_location("mutants_core_base", SCRIPT)
base = importlib.util.module_from_spec(SPEC)
sys.modules["mutants_core_base"] = base
SPEC.loader.exec_module(base)

# Answers `gh api ... PATH` with the fixture named after the path's last part
# before the query, or fails as `gh` does when it has none.
GH = """#!/usr/bin/env python3
import json, os, sys
path = sys.argv[-1].split("?")[0]
answers = json.load(open(os.environ["GH_ANSWERS"]))
if path not in answers:
    sys.exit("gh: Not Found (HTTP 404)")
pages = answers[path]
print(json.dumps(pages if "--slurp" in sys.argv else pages[0]))
"""

THIS_RUN = 999
OK = ["success"] * 6


def nightly_jobs(plan: str | None, shards: list[str]) -> list[dict]:
    listed = [{"name": "Mutation coverage gate", "conclusion": "failure"}]
    if plan:
        listed.append({"name": base.PLAN_JOB, "conclusion": plan})
    if shards == ["skipped"]:
        listed.append({"name": base.SHARD_JOB + "${{ matrix.shard }})", "conclusion": "skipped"})
    else:
        listed += [{"name": f"{base.SHARD_JOB}{i}/6)", "conclusion": c} for i, c in enumerate(shards)]
    return listed


class ChoosesTheBase(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.repo = os.path.join(tmp.name, "repo")
        self.bin = os.path.join(tmp.name, "bin")
        self.answers = os.path.join(tmp.name, "answers.json")
        os.makedirs(os.path.join(self.repo, base.SOURCES))
        os.makedirs(self.bin)
        gh = os.path.join(self.bin, "gh")
        with open(gh, "w") as f:
            f.write(GH)
        os.chmod(gh, 0o755)
        self.git("init", "-q", "-b", "master")
        # c[0] is the root; each later commit changes the core.
        self.c = [self.commit(f"{base.SOURCES}/lib.rs", str(i)) for i in range(5)]

    def git(self, *argv: str) -> str:
        config = ["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"]
        config += ["-c", "core.hooksPath=/dev/null"]
        argv = ["git", *config, *argv]
        return subprocess.run(argv, cwd=self.repo, check=True, capture_output=True, text=True).stdout.strip()

    def commit(self, path: str, text: str) -> str:
        with open(os.path.join(self.repo, path), "w") as f:
            f.write(text)
        self.git("add", path)
        self.git("commit", "-q", "--no-verify", "-m", text)
        return self.git("rev-parse", "HEAD")

    def script(self, nightlies: list[tuple], ref: str = "refs/heads/master", answers: dict | None = None):
        """Run the script after `nightlies`, newest first: (sha, run conclusion, jobs)."""
        runs = [{"id": THIS_RUN, "head_sha": self.c[-1], "conclusion": None}]
        # Were this run read as an earlier one, it would pass for a good base.
        pages = {f"repos/o/r/actions/runs/{THIS_RUN}/jobs": [{"jobs": nightly_jobs("success", OK)}]}
        for i, (sha, conclusion, listed) in enumerate(nightlies):
            runs.append({"id": i, "head_sha": sha, "conclusion": conclusion})
            # Two pages, the jobs on the second, as a run of over 100 jobs is.
            pages[f"repos/o/r/actions/runs/{i}/jobs"] = [{"jobs": []}, {"jobs": listed}]
        pages["repos/o/r/actions/workflows/ci.yml/runs"] = [{"workflow_runs": runs}]
        with open(self.answers, "w") as f:
            json.dump(pages if answers is None else answers, f)
        env = dict(os.environ, REPO="o/r", RUN_ID=str(THIS_RUN), REF=ref, GH_ANSWERS=self.answers)
        env["PATH"] = self.bin + os.pathsep + env["PATH"]
        return subprocess.run([sys.executable, SCRIPT], cwd=self.repo, env=env, capture_output=True, text=True)

    def assert_base(self, want: str, nightlies: list[tuple], changed: str = "true", **kw):
        ran = self.script(nightlies, **kw)
        self.assertEqual(ran.returncode, 0, ran.stderr)
        self.assertEqual(ran.stdout, f"base={want}\nchanged={changed}\n", ran.stderr)

    def test_the_newest_nightly_that_tested_its_lines(self):
        good = nightly_jobs("success", OK)
        self.assert_base(self.c[3], [(self.c[3], "success", good), (self.c[2], "success", good)])

    def test_a_nightly_that_failed_elsewhere_still_covered_them(self):
        good = nightly_jobs("success", OK)
        for conclusion in ("failure", "cancelled"):
            with self.subTest(conclusion):
                self.assert_base(self.c[3], [(self.c[3], conclusion, good)])

    def test_a_nightly_with_nothing_changed_covered_them(self):
        self.assert_base(self.c[3], [(self.c[3], "failure", nightly_jobs("success", ["skipped"]))])

    def test_a_nightly_that_did_not_test_its_lines_is_passed_over(self):
        good = (self.c[1], "success", nightly_jobs("success", OK))
        for why, conclusion, listed in [
            ("a shard failed", "failure", nightly_jobs("success", OK[:5] + ["failure"])),
            ("a shard hit its job timeout", "failure", nightly_jobs("success", OK[:5] + ["cancelled"])),
            ("the plan failed", "failure", nightly_jobs("failure", ["skipped"])),
            ("cancelled before the shards", "cancelled", nightly_jobs("success", ["skipped"])),
            ("a shard has no conclusion", "failure", nightly_jobs("success", [*OK[:5], None])),
            ("no shard is listed", "failure", nightly_jobs("success", [])),
            ("older than these jobs", "success", nightly_jobs(None, [])),
        ]:
            with self.subTest(why):
                self.assert_base(self.c[1], [(self.c[3], conclusion, listed), good])

    def test_a_nightly_off_this_history_is_passed_over(self):
        good = nightly_jobs("success", OK)
        self.assert_base(self.c[2], [("0" * 40, "success", good), (self.c[2], "success", good)])

    def test_when_none_covered_them_the_oldest_attempt_is_included(self):
        bad = nightly_jobs("success", ["failure"] * 6)
        old = nightly_jobs(None, [])
        self.assert_base(
            self.c[1], [(self.c[3], "failure", bad), (self.c[2], "failure", bad), (self.c[1], "failure", old)]
        )

    def test_with_no_earlier_nightly_the_parent_commit(self):
        """And never this run's own head, though a re-run is listed too."""
        self.assert_base(self.c[3], [])

    def test_no_change_to_the_core_since_the_base(self):
        self.commit("README.md", "docs only")
        self.assert_base(self.c[4], [(self.c[4], "success", nightly_jobs("success", OK))], changed="false")

    def test_a_dispatched_branch_compares_with_where_it_left_master(self):
        self.git("update-ref", "refs/remotes/origin/master", self.c[2])
        self.assert_base(self.c[2], [], ref="refs/heads/feat/x")

    def test_an_api_failure_is_not_a_base(self):
        ran = self.script([], answers={})
        self.assertNotEqual(ran.returncode, 0)
        self.assertEqual(ran.stdout, "")


class NamesTheWorkflowsJobs(unittest.TestCase):
    """The script finds the jobs by `name:`, so a rename has to reach it."""

    def setUp(self):
        with open(WORKFLOW) as f:
            self.names = re.findall(r"^    name: (.+)$", f.read(), re.M)

    def test_the_plan_job(self):
        self.assertIn(base.PLAN_JOB, self.names)

    def test_the_shard_job(self):
        self.assertIn(base.SHARD_JOB + "${{ matrix.shard }})", self.names)


if __name__ == "__main__":
    unittest.main()
