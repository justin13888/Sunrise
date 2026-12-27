#!/usr/bin/env python3
"""Reject a core migration whose number a vault may already be past.

`Db::run_migrations` runs only the migrations numbered above the version a vault
is stamped with, so one numbered at or below the highest already on `master`
never runs on a vault that opened a build of `master`. Two branches that take
the same number can each pass every test alone.

Fails when two files in `crates/sunrise-storage/migrations/` share a number, or
when a file that is not on the base has a number at or below the highest there.
The base is the merge base with `origin/master`, and where that is `HEAD`, as on
`master` itself, the first parent of `HEAD` too. A gap is allowed: a branch may leave out a number another one
holds.

Usage: migration-order-gate.py [--root PATH] [--base REF]

Exit codes: 0 clean, 1 a violation, 2 the gate could not run.
"""

from __future__ import annotations

import argparse
import pathlib
import re
import subprocess
import sys

MIGRATIONS = "crates/sunrise-storage/migrations"
NAME = re.compile(r"(\d{4})_\w+\.sql")


class CannotRun(Exception):
    pass


def git(root: pathlib.Path, *argv: str) -> str:
    proc = subprocess.run(["git", "-C", str(root), *argv], capture_output=True, text=True)
    if proc.returncode:
        raise CannotRun(f"`git {' '.join(argv)}` failed: {proc.stderr.strip()}")
    return proc.stdout.strip()


def bases_of(root: pathlib.Path) -> list[str]:
    base = git(root, "merge-base", "HEAD", "origin/master")
    if base == git(root, "rev-parse", "HEAD"):
        return [base, git(root, "rev-parse", "HEAD^1")]
    return [base]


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
    for problem in found:
        print(f"::error::migration-order: {problem}")
    if found:
        return 1
    print(f"OK: migration-order clean ({len(here)} migrations, {len(here.keys() - there[0].keys())} new).")
    return 0


if __name__ == "__main__":
    sys.exit(main())
