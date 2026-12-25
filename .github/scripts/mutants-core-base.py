#!/usr/bin/env python3
"""Choose the commit the nightly mutation of `sunrise-core` compares with.

Usage: mutants-core-base.py >> "$GITHUB_OUTPUT"

Prints `base=<sha>` and `changed=<true|false>` on stdout, and the reason on
stderr. `ci.yml`'s `mutants-core-changed-plan` job runs it; the shards after it
mutate only the lines of the crate that differ between `base` and `HEAD`.

Which commit
------------

- On `master`, the head of the newest earlier nightly that covered its own
  changed lines: its plan job succeeded, and its shards all succeeded or were
  skipped because nothing had changed. A nightly whose shards failed, lost
  their runner or were cancelled is passed over, so its commits stay in the
  next night's diff.
- Where no nightly listed covered its lines, the parent of the oldest one that
  tried, which keeps every commit those attempts left behind.
- Where none has tried, the parent commit.
- On any other branch, dispatched by hand, the commit where it left `master`.

What the rest of the run concluded does not matter: another job's failure takes
nothing away from what these shards tested.

Reads `REPO`, `RUN_ID` and `REF` from the environment, and the earlier runs
through `gh api`. An API or git failure exits non-zero, which leaves this
nightly uncovered and its commits to the next one.
"""

from __future__ import annotations

import json
import os
import subprocess
import sys

# The `name:` of the two jobs in ci.yml. GitHub lists a matrix job once a shard
# with the shard in brackets, and once with its unexpanded name when skipped.
PLAN_JOB = "Changed core lines"
SHARD_JOB = "Mutation of changed core lines ("

# How far back to look, in nightlies.
NIGHTLIES = 20

SOURCES = "crates/sunrise-core/src"


def run(*argv: str) -> str:
    return subprocess.run(argv, check=True, stdout=subprocess.PIPE, text=True).stdout.strip()


def is_ancestor(sha: str) -> bool:
    """Whether `sha` is in HEAD's history. False too for a commit git lacks."""
    argv = ["git", "merge-base", "--is-ancestor", sha, "HEAD"]
    return subprocess.run(argv, stderr=subprocess.DEVNULL).returncode == 0


def nightlies(repo: str, run_id: str) -> list[dict]:
    """The finished nightlies on `master` other than this run, newest first."""
    query = f"branch=master&event=schedule&status=completed&per_page={NIGHTLIES}"
    listed = json.loads(run("gh", "api", f"repos/{repo}/actions/workflows/ci.yml/runs?{query}"))
    return [r for r in listed["workflow_runs"] if str(r["id"]) != run_id]


def jobs(repo: str, run_id: int) -> list[dict]:
    path = f"repos/{repo}/actions/runs/{run_id}/jobs?per_page=100"
    pages = json.loads(run("gh", "api", "--paginate", "--slurp", path))
    return [job for page in pages for job in page["jobs"]]


def attempted(listed: list[dict]) -> bool:
    return any(j["name"] == PLAN_JOB for j in listed)


def covered(conclusion: str, listed: list[dict]) -> bool:
    """Whether a nightly tested the core lines it was given, or had none."""
    plan = [j["conclusion"] for j in listed if j["name"] == PLAN_JOB]
    shards = {j["conclusion"] for j in listed if j["name"].startswith(SHARD_JOB)}
    if plan != ["success"]:
        return False
    # In a cancelled run a skip may be the cancellation's, not the plan's.
    return shards == {"success"} or (shards == {"skipped"} and conclusion != "cancelled")


def choose(repo: str, run_id: str, ref: str) -> tuple[str, str]:
    """The base commit, and why."""
    if ref != "refs/heads/master":
        return run("git", "merge-base", "origin/master", "HEAD"), "where this branch left master"
    oldest = None
    for nightly in nightlies(repo, run_id):
        sha = nightly["head_sha"]
        if not is_ancestor(sha):
            continue
        listed = jobs(repo, nightly["id"])
        if covered(nightly["conclusion"], listed):
            return sha, f"nightly {nightly['id']} is the newest that covered its changed core lines"
        if attempted(listed):
            oldest = nightly
    if oldest:
        reason = f"no nightly covered its changed core lines; starting before the oldest that tried, {oldest['id']}"
        return run("git", "rev-parse", f"{oldest['head_sha']}^"), reason
    return run("git", "rev-parse", "HEAD^"), "no earlier nightly found; comparing with the parent commit"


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
