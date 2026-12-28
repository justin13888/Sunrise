#!/usr/bin/env python3
"""Which commit `mutants-core-base.py` compares `sunrise-core` with, as assertions.

The script's failure mode is silent: a base that is too new leaves commits no
nightly ever mutates, and every job still goes green. So each way a nightly can
end without testing its lines is asserted to be passed over.

The cases run the script as the workflow does, in a temporary git repository
with a `gh` on PATH that answers from fixtures. Three more read this repository's
ci.yml, because the script finds jobs and a step by name, and one its history, because
the script dates nightlies by a commit. Run it directly:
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

# Answers `gh api ... PATH` with the fixture named after the path before the
# query, or fails as `gh` does when it has none. The run listing is filtered and
# paged by its query, as GitHub does it, so a filter the script drops lets in the
# runs that filter keeps out.
GH = """#!/usr/bin/env python3
import json, os, sys
from urllib.parse import parse_qsl
path, _, query = sys.argv[-1].partition("?")
query = dict(parse_qsl(query))
answers = json.load(open(os.environ["GH_ANSWERS"]))
if path not in answers:
    sys.exit("gh: Not Found (HTTP 404)")
pages = answers[path]
if path.endswith("/ci.yml/runs"):
    size, page = int(query.pop("per_page", 30)), int(query.pop("page", 1))
    fields = {"branch": "head_branch", "event": "event", "status": "status"}
    runs = [r for r in pages if all(r[fields[k]] == v for k, v in query.items())]
    print(json.dumps({"workflow_runs": runs[(page - 1) * size : page * size]}))
else:
    print(json.dumps(pages if "--slurp" in sys.argv else pages[0]))
"""

THIS_RUN = 999
OK = ["success"] * 6


def report_job(step: str, conclusion: str) -> dict:
    steps = [{"name": "Set up job", "conclusion": "success"}, {"name": base.REPORT_STEP, "conclusion": step}]
    return {"name": base.REPORT_JOB, "conclusion": conclusion, "steps": steps}


REPORTED = report_job("success", "success")


def nightly_jobs(plan: str | None, shards: list[str], report: dict | None = REPORTED) -> list[dict]:
    listed = [{"name": "Mutation coverage gate", "conclusion": "failure"}]
    if plan:
        listed.append({"name": base.PLAN_JOB, "conclusion": plan})
    if shards == ["skipped"]:
        listed.append({"name": base.SHARD_JOB + "${{ matrix.shard }})", "conclusion": "skipped"})
    else:
        listed += [{"name": f"{base.SHARD_JOB}{i}/6)", "conclusion": c} for i, c in enumerate(shards)]
        listed += [report] if report else []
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
        # Every commit changes the core; those in `c` come after the script.
        self.old = [self.commit(f"{base.SOURCES}/lib.rs", f"old {i}") for i in range(3)]
        self.introduced = self.commit("script.py", "add the script")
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

    def copy_of_the_script(self) -> str:
        """The script, dating nightlies by this repository's commit."""
        with open(SCRIPT) as f:
            source = f.read()
        self.assertEqual(source.count(base.INTRODUCED), 1)
        copy = os.path.join(self.bin, "mutants-core-base.py")
        with open(copy, "w") as f:
            f.write(source.replace(base.INTRODUCED, self.introduced))
        return copy

    def script(self, nightlies: list[tuple], ref: str = "refs/heads/master", answers: dict | None = None):
        """Run the script after `nightlies`, newest first: (sha, run conclusion, jobs)."""
        head = self.git("rev-parse", "HEAD")
        nightly = {"head_branch": "master", "event": "schedule", "status": "completed"}
        # None of these is an earlier finished nightly on master. Were one read
        # as that, it would pass for a good base, and the base would be HEAD.
        runs = [
            {**nightly, "id": THIS_RUN},
            {**nightly, "id": 1001, "head_branch": "feat/x"},
            {**nightly, "id": 1002, "event": "push"},
            {**nightly, "id": 1003, "status": "in_progress"},
        ]
        runs = [{**r, "head_sha": head, "conclusion": "success"} for r in runs]
        pages = {f"repos/o/r/actions/runs/{r['id']}/jobs": [{"jobs": nightly_jobs("success", OK)}] for r in runs}
        for i, (sha, conclusion, listed) in enumerate(nightlies):
            runs.append({**nightly, "id": i, "head_sha": sha, "conclusion": conclusion})
            # Two pages, the jobs on the second, as a run of over 100 jobs is.
            pages[f"repos/o/r/actions/runs/{i}/jobs"] = [{"jobs": []}, {"jobs": listed}]
        pages["repos/o/r/actions/workflows/ci.yml/runs"] = runs
        with open(self.answers, "w") as f:
            json.dump(pages if answers is None else answers, f)
        env = dict(os.environ, REPO="o/r", RUN_ID=str(THIS_RUN), REF=ref, GH_ANSWERS=self.answers)
        env["PATH"] = self.bin + os.pathsep + env["PATH"]
        argv = [sys.executable, self.copy_of_the_script()]
        return subprocess.run(argv, cwd=self.repo, env=env, capture_output=True, text=True)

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

    def test_a_night_too_large_for_its_time_does_not_hold_the_next(self):
        """Its shards stopped at their limit, and its report named the rest and went red, too little being tested."""
        cut_short = nightly_jobs("success", OK, report_job("success", "failure"))
        self.assert_base(self.c[3], [(self.c[3], "failure", cut_short)])

    def test_a_nightly_that_did_not_test_its_lines_is_passed_over(self):
        good = (self.c[1], "success", nightly_jobs("success", OK))
        for why, conclusion, listed in [
            ("a shard failed", "failure", nightly_jobs("success", OK[:5] + ["failure"])),
            ("a shard hit its job timeout", "failure", nightly_jobs("success", OK[:5] + ["cancelled"])),
            ("the plan failed", "failure", nightly_jobs("failure", ["skipped"])),
            ("cancelled before the shards", "cancelled", nightly_jobs("success", ["skipped"])),
            ("a shard has no conclusion", "failure", nightly_jobs("success", [*OK[:5], None])),
            ("no shard is listed", "failure", nightly_jobs("success", [])),
            ("the plan is not listed", "failure", nightly_jobs(None, [])),
            ("it could not write its report", "failure", nightly_jobs("success", OK, report_job("failure", "failure"))),
            ("its report was cancelled", "cancelled", nightly_jobs("success", OK, {**REPORTED, "steps": []})),
            ("it has no report", "failure", nightly_jobs("success", OK, None)),
            ("a shard failed and the report says so", "failure", nightly_jobs("success", [*OK[:5], "failure"], report_job("success", "failure"))),
        ]:
            with self.subTest(why):
                self.assert_base(self.c[1], [(self.c[3], conclusion, listed), good])

    def test_a_nightly_off_this_history_is_passed_over(self):
        good = nightly_jobs("success", OK)
        self.assert_base(self.c[2], [("0" * 40, "success", good), (self.c[2], "success", good)])

    def test_the_first_night_starts_at_the_last_nightly_before_the_script(self):
        old = nightly_jobs(None, [])
        self.assert_base(self.old[1], [(self.old[1], "failure", old), (self.old[0], "failure", old)])

    def test_until_a_night_covers_its_lines_each_starts_where_the_first_did(self):
        bad = nightly_jobs("success", ["failure"] * 6)
        old = nightly_jobs(None, [])
        tried = [(self.c[3], "failure", bad), (self.c[2], "failure", bad)]
        self.assert_base(self.old[1], [*tried, (self.old[1], "failure", old), (self.old[0], "failure", old)])

    def test_moving_the_script_does_not_make_a_failed_nightly_the_base(self):
        self.git("mv", "script.py", "moved.py")
        self.commit(f"{base.SOURCES}/lib.rs", "after the move")
        bad = (self.c[3], "failure", nightly_jobs("success", ["failure"] * 6))
        good = (self.c[1], "success", nightly_jobs("success", OK))
        self.assert_base(self.c[1], [bad, good])

    def test_a_missing_introducing_commit_is_not_a_base(self):
        self.introduced = "0" * 40
        ran = self.script([(self.c[3], "success", nightly_jobs("success", OK))])
        self.assertNotEqual(ran.returncode, 0)
        self.assertEqual(ran.stdout, "")

    def test_failed_nights_that_fill_a_page_do_not_hide_the_last_covered_one(self):
        bad = (self.c[3], "failure", nightly_jobs("success", ["failure"] * 6))
        good = (self.c[1], "success", nightly_jobs("success", OK))
        self.assert_base(self.c[1], [bad] * (base.PER_PAGE + 1) + [good])

    def test_a_base_with_nothing_earlier_to_go_by_states_the_loss(self):
        bad = nightly_jobs("success", ["failure"] * 6)
        for why, want, nightlies in [
            ("only failures are listed", self.c[1], [(self.c[3], "failure", bad), (self.c[2], "failure", bad)]),
            ("no nightly is listed", self.c[3], []),
        ]:
            with self.subTest(why):
                self.assert_base(want, nightlies)
                self.assertIn("may never have been mutated", self.script(nightlies).stderr)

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
            self.text = f.read()
        self.names = re.findall(r"^    name: (.+)$", self.text, re.M)

    def test_the_plan_job(self):
        self.assertIn(base.PLAN_JOB, self.names)

    def test_the_shard_job(self):
        self.assertIn(base.SHARD_JOB + "${{ matrix.shard }})", self.names)

    def test_the_report_and_its_step(self):
        job = self.text.split(f"\n    name: {base.REPORT_JOB}\n")
        self.assertEqual(len(job), 2)
        body = re.split(r"^  [\w-]+:$", job[1], flags=re.M)[0]
        self.assertEqual(body.count(f"\n      - name: {base.REPORT_STEP}\n"), 1)


class DatesNightliesByTheCommitThatAddedTheScript(unittest.TestCase):
    def test_the_commit_added_it(self):
        def git(*argv: str) -> subprocess.CompletedProcess:
            return subprocess.run(["git", *argv], cwd=HERE, capture_output=True, text=True)

        if git("cat-file", "-e", f"{base.INTRODUCED}^^{{commit}}").returncode:
            self.skipTest("a shallow checkout does not have the commit and its parent")
        added = git("diff", "--name-only", "--diff-filter=A", f"{base.INTRODUCED}^", base.INTRODUCED)
        # The path it was added at, which a later move does not change.
        self.assertIn(".github/scripts/mutants-core-base.py", added.stdout.splitlines())


if __name__ == "__main__":
    unittest.main()
