#!/usr/bin/env python3
"""Reject a core migration whose number a vault may already be past.

`Db::run_migrations` runs only the migrations numbered above the version a vault
is stamped with, so one numbered at or below the highest already on `master`
never runs on a vault that opened a build of `master`. Two branches that take
the same number can each pass every test alone.

Fails when two files in `crates/sunrise-storage/migrations/` share a number, or
when a file that is not on the base has a number at or below the highest there.
The base is the merge base with `origin/master`, and where that is `HEAD`, as on
`master` itself, the first parent of `HEAD` too. A gap is allowed: a branch may
leave out a number another one holds.

One push to `master` can carry several commits. There the gate also compares
with the head the push replaced, which the workflow passes in `PUSH_BEFORE`, and
with the parent of each commit since that changed the migrations. It refuses to
run on such a push without that value, or with one this clone does not have. An
all-zero one means the push created `master`, so there is nothing to compare
with: it says so and checks the first parent alone.

Usage: migration-order-gate.py [--root PATH] [--base REF]

Exit codes: 0 clean, 1 a violation, 2 the gate could not run.
"""

from __future__ import annotations

import argparse
import os
import pathlib
import re
import subprocess
import sys

MIGRATIONS = "crates/sunrise-storage/migrations"
NAME = re.compile(r"(\d{4})_\w+\.sql")
SHA = re.compile(r"[0-9a-f]{40}|[0-9a-f]{64}")


class CannotRun(Exception):
    pass


def git(root: pathlib.Path, *argv: str) -> str:
    proc = subprocess.run(["git", "-C", str(root), *argv], capture_output=True, text=True)
    if proc.returncode:
        raise CannotRun(f"`git {' '.join(argv)}` failed: {proc.stderr.strip()}")
    return proc.stdout.strip()


def bases_of(root: pathlib.Path) -> list[str]:
    base = git(root, "merge-base", "HEAD", "origin/master")
    bases = [base]
    if base == git(root, "rev-parse", "HEAD"):
        bases.append(git(root, "rev-parse", "HEAD^1"))
    if (os.environ.get("GITHUB_EVENT_NAME"), os.environ.get("GITHUB_REF")) == ("push", "refs/heads/master"):
        bases += pushed_over(root, os.environ.get("PUSH_BEFORE", ""))
    return bases


def pushed_over(root: pathlib.Path, before: str) -> list[str]:
    """The head a push to `master` replaced, and each state of the migrations
    between it and `HEAD`."""
    if not SHA.fullmatch(before):
        raise CannotRun(f"PUSH_BEFORE is {before!r} on a push to master, not the commit it replaced")
    if not before.strip("0"):
        print("::warning::migration-order: this push created master, so only the first parent of HEAD is compared")
        return []
    before = git(root, "rev-parse", "--verify", f"{before}^{{commit}}")
    changed = git(root, "rev-list", "--first-parent", f"{before}..HEAD", "--", MIGRATIONS).split()
    return [before, *(git(root, "rev-parse", f"{commit}^1") for commit in changed)]


def migrations_at(root: pathlib.Path, commit: str) -> dict[str, int]:
    listed = git(root, "ls-tree", "--name-only", f"{commit}:{MIGRATIONS}").splitlines()
    return numbered([name for name in listed if name.endswith(".sql")])


def numbered(names: list[str]) -> dict[str, int]:
    found = {}
    for name in names:
        match = NAME.fullmatch(name)
        if not match:
            raise CannotRun(f"{MIGRATIONS}/{name} is not named <NNNN>_<name>.sql")
        found[name] = int(match[1])
    if not found:
        raise CannotRun(f"no migration found under {MIGRATIONS}")
    return found


def shared(here: dict[str, int]) -> list[str]:
    found = []
    by_number: dict[int, str] = {}
    for name, number in sorted(here.items()):
        if number in by_number:
            found.append(f"{by_number[number]} and {name} share the number {number:04}.")
        by_number[number] = name
    return found


def out_of_order(here: dict[str, int], base: dict[str, int]) -> list[str]:
    highest = max(base.values())
    return [
        f"{name} is new, but the base already has {highest:04}. A vault at that"
        f" version would never run it. Number it above {highest:04}."
        for name, number in sorted(here.items())
        if name not in base and number <= highest
    ]


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--root", type=pathlib.Path, default=pathlib.Path(__file__).resolve().parents[2])
    parser.add_argument("--base")
    args = parser.parse_args()
    try:
        directory = args.root / MIGRATIONS
        here = numbered([path.name for path in directory.glob("*.sql")])
        bases = [args.base] if args.base else bases_of(args.root)
        there = [migrations_at(args.root, base) for base in bases]
    except CannotRun as error:
        print(f"::error::migration-order: {error}")
        return 2
    found = shared(here)
    for base in there:
        found += out_of_order(here, base)
    for problem in dict.fromkeys(found):
        print(f"::error::migration-order: {problem}")
    if found:
        return 1
    print(f"OK: migration-order clean ({len(here)} migrations, {len(here.keys() - there[0].keys())} new).")
    return 0


if __name__ == "__main__":
    sys.exit(main())
