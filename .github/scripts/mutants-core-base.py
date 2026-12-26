#!/usr/bin/env python3
"""Choose the commit the nightly mutation of `sunrise-core` compares with.

Usage: mutants-core-base.py >> "$GITHUB_OUTPUT"

Prints `base=<sha>` and `changed=<true|false>` on stdout, and the reason on
stderr. `ci.yml`'s `mutants-core-changed-plan` job runs it; the shards after it
mutate only the lines of the crate that differ between `base` and `HEAD`.

Which commit
------------

- On `master`, the head of the newest earlier nightly that covered its own
  changed lines: its plan job succeeded, and either its shards were skipped
  because nothing had changed, or they all succeeded and its report was written.
  A shard that reached its time limit succeeds and the report names what it left
  untested, which turns the report's job red. That job's conclusion is not read,
  only its report step's, so a day too large for one night does not hold every
  later one. A nightly whose shards failed, lost their runner or were cancelled
  is passed over, so its commits stay in the next night's diff, and so is one
  whose report was never written.
- Where none has yet, the head of the newest nightly from before the commit that
  started this testing. That is where the first night starts, and where each later one
  starts again until a night covers its lines.
- Where GitHub lists neither, the parent of the oldest nightly listed, or of
  `HEAD` if there is none. Earlier commits may be left out, and the notice says
  so.
- On any other branch, dispatched by hand, the commit where it left `master`.

The nightlies are listed page by page until one of the first two is found, so
no number of failed nights moves the base forward.

What the rest of the run concluded does not matter: another job's failure takes
nothing away from what these shards tested.

Reads `REPO`, `RUN_ID` and `REF` from the environment, and the earlier runs
through `gh api`. An API or git failure exits non-zero, which leaves this
nightly uncovered and its commits to the next one.
"""

from __future__ import annotations

import itertools
import json
import os
import subprocess
import sys
from collections.abc import Iterator

# The `name:` of the three jobs in ci.yml, and of the step that writes the
# report. GitHub lists a matrix job once a shard with the shard in brackets, and
# once with its unexpanded name when skipped.
PLAN_JOB = "Changed core lines"
SHARD_JOB = "Mutation of changed core lines ("
REPORT_JOB = "Changed core report"
REPORT_STEP = "Report what was tested and what was not"

# The commit on `master` that added this script. A nightly without it in its
# history is from before nightlies tested changed lines. A commit, not this
# file's path: after a move, every earlier nightly would lack the new path.
INTRODUCED = "0f7d38f4c09848787a2546ea628beb2b2a95f384"

# How many nightlies to list at a time.
PER_PAGE = 20

SOURCES = "crates/sunrise-core/src"


def run(*argv: str) -> str:
    return subprocess.run(argv, check=True, stdout=subprocess.PIPE, text=True).stdout.strip()


def is_ancestor(sha: str) -> bool:
    """Whether `sha` is in HEAD's history. False too for a commit git lacks."""
    argv = ["git", "merge-base", "--is-ancestor", sha, "HEAD"]
    return subprocess.run(argv, stderr=subprocess.DEVNULL).returncode == 0


def predates_script(sha: str) -> bool:
    """Whether `sha` is without `INTRODUCED`. Raises if git lacks either commit."""
    ran = subprocess.run(["git", "merge-base", "--is-ancestor", INTRODUCED, sha])
    if ran.returncode not in (0, 1):
        ran.check_returncode()
    return ran.returncode == 1


def nightlies(repo: str, run_id: str) -> Iterator[dict]:
    """The finished nightlies on `master` other than this run, newest first."""
    query = f"branch=master&event=schedule&status=completed&per_page={PER_PAGE}"
    path = f"repos/{repo}/actions/workflows/ci.yml/runs?{query}"
    for page in itertools.count(1):
        listed = json.loads(run("gh", "api", f"{path}&page={page}"))["workflow_runs"]
        if not listed:
            return
        yield from (r for r in listed if str(r["id"]) != run_id)


def jobs(repo: str, run_id: int) -> list[dict]:
    path = f"repos/{repo}/actions/runs/{run_id}/jobs?per_page=100"
    pages = json.loads(run("gh", "api", "--paginate", "--slurp", path))
    return [job for page in pages for job in page["jobs"]]


def covered(conclusion: str, listed: list[dict]) -> bool:
    """Whether a nightly tested the core lines it was given or named those it did not, or had none."""
    plan = [j["conclusion"] for j in listed if j["name"] == PLAN_JOB]
    shards = {j["conclusion"] for j in listed if j["name"].startswith(SHARD_JOB)}
    if plan != ["success"]:
        return False
    if shards == {"skipped"}:
        # In a cancelled run a skip may be the cancellation's, not the plan's.
        return conclusion != "cancelled"
    steps = [s for j in listed if j["name"] == REPORT_JOB for s in j.get("steps") or []]
    reported = [s["conclusion"] for s in steps if s["name"] == REPORT_STEP]
    return shards == {"success"} and reported == ["success"]


def choose(repo: str, run_id: str, ref: str) -> tuple[str, str]:
    """The base commit, and why."""
    if ref != "refs/heads/master":
        return run("git", "merge-base", "origin/master", "HEAD"), "where this branch left master"
    oldest = None
    for nightly in nightlies(repo, run_id):
        sha = nightly["head_sha"]
        if not is_ancestor(sha):
            continue
        if predates_script(sha):
            reason = f"no nightly covered its changed core lines; {nightly['id']} is the last from before they tried"
            return sha, reason
        if covered(nightly["conclusion"], jobs(repo, nightly["id"])):
            return sha, f"nightly {nightly['id']} is the newest that covered its changed core lines"
        oldest = nightly
    lost = "core commits before this base may never have been mutated"
    if oldest:
        reason = f"no nightly covered its changed core lines; starting before the oldest listed, {oldest['id']}; {lost}"
        return run("git", "rev-parse", f"{oldest['head_sha']}^"), reason
    return run("git", "rev-parse", "HEAD^"), f"no earlier nightly found; comparing with the parent commit; {lost}"


def main() -> int:
    base, reason = choose(os.environ["REPO"], os.environ["RUN_ID"], os.environ["REF"])
    diff = subprocess.run(["git", "diff", "--quiet", base, "HEAD", "--", SOURCES]).returncode
    if diff not in (0, 1):
        return diff
    print(f"::notice::Base {base}: {reason}.", file=sys.stderr)
    print(f"base={base}")
    print(f"changed={'true' if diff else 'false'}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
