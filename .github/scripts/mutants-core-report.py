#!/usr/bin/env python3
"""Say what a nightly tested of `sunrise-core`'s changed lines, and what not.

Usage: mutants-core-report.py <directory> --shards <n> --result <result>

`ci.yml`'s `mutants-core-changed-report` job runs it over the shards' artifacts,
one subdirectory each. A shard leaves cargo-mutants' `mutants.json` (what it was
given) and `outcomes.json` (what it tested), or only its `revision.json` when it
was given nothing. A mutant in the first and not the second is untested: the
shard's time limit came first, or its build broke.

The report goes to the file `GITHUB_STEP_SUMMARY` names, and to stdout without
one: the counts, the seed of the shuffle, the survivors, every file with an
untested mutant, and those mutants by name. Survivors fail nothing, because no
floor covers one day's changes.

`measured=false` goes to the file `GITHUB_OUTPUT` names, with an error
annotation for each reason, and the job's last step fails on it, when

- a shard left no result;
- the shards' job did not succeed (`--result`): one died, could not build, had
  failing unmutated tests, or reached its limit before its first mutant; or
- mutants were left, and fewer were tested than both `FLOOR` a shard and half of
  those given.

A night that ran out of time above that floor is a sample, and says so in a
warning annotation: `measured=true`. No later night tests the rest, nor what a
night under the floor left.

Exits 0 once the report is written: `mutants-core-base.py` moves the base only
past a night whose report was. Exits 2 for artifacts it cannot read.
"""

from __future__ import annotations

import argparse
import json
import os
import pathlib
import sys

CAUGHT, MISSED, TIMEOUT, UNVIABLE = "CaughtMutant", "MissedMutant", "Timeout", "Unviable"
VERDICTS = (CAUGHT, MISSED, TIMEOUT, UNVIABLE)

# How many mutants a shard has to test, on average, for a night cut short to
# count as a sample. On nightly 52097417898 the slowest of six shards tested 43
# in its 300 minutes and all of them 377. A quarter of the slowest is not a large
# diff but a suite or a runner that no longer works. A night given few mutants
# needs only half of them, so that one left over does not fail it.
FLOOR = 10

# How many files an annotation names. The summary has them all.
NAMED = 10


def load(shard: pathlib.Path, name: str) -> object | None:
    """The shard's one file of that name, wherever its artifact put it."""
    found = sorted(shard.rglob(name))
    if len(found) > 1:
        raise ValueError(f"{shard} holds {len(found)} files named {name}")
    return json.loads(found[0].read_text()) if found else None


def shard_verdicts(shard: pathlib.Path) -> dict[str, str | None]:
    """Each mutant the shard was given, with its verdict or None."""
    given = load(shard, "mutants.json")
    outcomes = load(shard, "outcomes.json")
    if given is None:
        if outcomes is not None or load(shard, "revision.json") is None:
            raise ValueError(f"{shard} does not say which mutants it was given")
        return {}
    verdicts: dict[str, str | None] = {mutant["name"]: None for mutant in given}
    for outcome in outcomes["outcomes"] if outcomes else []:
        if outcome["scenario"] == "Baseline":
            continue
        name, verdict = outcome["scenario"]["Mutant"]["name"], outcome["summary"]
        if name not in verdicts or verdict not in VERDICTS:
            raise ValueError(f"{shard} has an outcome it cannot have: {verdict} for {name}")
        verdicts[name] = verdict
    return verdicts


def listing(title: str, names: list[str]) -> list[str]:
    return ["", f"### {title}", "", "```", *names, "```"] if names else []


def seed_of(shards: list[pathlib.Path]) -> str | None:
    """The seed the shards shuffled with, or None where none tested anything."""
    seeds = {found["seed"] for shard in shards if (found := load(shard, "outcomes.json"))}
    if len(seeds) > 1:
        raise ValueError(f"the shards shuffled with different seeds: {sorted(seeds)}")
    return seeds.pop() if seeds else None


def by_file(verdicts: dict[str, str | None]) -> dict[str, tuple[int, int]]:
    """How many mutants of each file were tested, of how many. The least tested first."""
    counts: dict[str, tuple[int, int]] = {}
    for name, verdict in verdicts.items():
        file = name.split(":")[0]
        tested, given = counts.get(file, (0, 0))
        counts[file] = tested + (verdict is not None), given + 1
    return dict(sorted(counts.items(), key=lambda c: (c[1][0] / c[1][1], -c[1][1], c[0])))


def some(files: list[str]) -> str:
    more = f" and {len(files) - NAMED} more" if len(files) > NAMED else ""
    return ", ".join(files[:NAMED]) + more


def cut_short(verdicts: dict[str, str | None], tested: int) -> tuple[str, list[str]]:
    """The warning for a night that ran out of time, and its table of files."""
    files = by_file(verdicts)
    none = [file for file, (done, _) in files.items() if not done]
    # Under half the share of the whole diff that was tested.
    few = [f for f, (done, given) in files.items() if done and done / given < tested / len(verdicts) / 2]
    warning = f"Out of time: {tested} of {len(verdicts)} mutants of changed core lines were tested, a shuffled sample."
    warning += f" Files with none tested: {some(none) or 'no file'}. With few: {some(few) or 'no file'}."
    rows = [f"| `{file}` | {done} | {given} |" for file, (done, given) in files.items() if done < given]
    return warning, ["", "| File with untested mutants | Tested | Mutants |", "|---|---|---|", *rows]


def report(directory: pathlib.Path, shards: int, result: str) -> tuple[str, list[str], str | None]:
    """The report in Markdown, why the night is a failure, and the warning if it ran out of time."""
    found = sorted(path for path in directory.iterdir() if path.is_dir()) if directory.is_dir() else []
    if len(found) > shards:
        raise ValueError(f"{len(found)} shards reported and {shards} were expected")
    verdicts: dict[str, str | None] = {}
    for shard in found:
        verdicts |= shard_verdicts(shard)
    seed = seed_of(found)
    by = {v: sorted(name for name, got in verdicts.items() if got == v) for v in (*VERDICTS, None)}
    untested, lost = by[None], shards - len(found)
    tested = len(verdicts) - len(untested)

    failures = []
    if lost:
        failures.append(f"{lost} of {shards} shards left no result, so their mutants are not counted here.")
    if result != "success":
        failures.append(f"The shards' job ended in `{result}`, so the next nightly tests these lines again.")
    least = min(FLOOR * shards, (len(verdicts) + 1) // 2)
    if untested and tested < least:
        failures.append(f"Only {tested} of {len(verdicts)} mutants were tested, and {least} is the least that counts.")

    lines = [f"Tested {tested} of {len(verdicts)} mutants of changed `sunrise-core` lines."]
    if seed is not None:
        lines.append(f"The order was shuffled with seed `{seed}`.")
    lines += [f"**{failure}**" for failure in failures]
    warning, table = cut_short(verdicts, tested) if untested else (None, [])
    if untested:
        lines.append(f"**{len(untested)} were not tested.** They are named below, and no later night tests them")
        lines.append("unless their lines change again or a shard of this run failed.")
    counts = f"Caught {len(by[CAUGHT])}, missed {len(by[MISSED])}, timed out {len(by[TIMEOUT])}"
    lines += ["", f"{counts}, did not build {len(by[UNVIABLE])}.", *table]
    lines += listing("Missed", by[MISSED]) + listing("Timed out", by[TIMEOUT]) + listing("Not tested", untested)
    return "\n".join(lines) + "\n", failures, None if failures else warning


def append(variable: str, text: str) -> None:
    """Append to the file GitHub names in `variable`, or print."""
    path = os.environ.get(variable)
    if not path:
        print(text, end="")
        return
    with open(path, "a") as f:
        f.write(text)


def main() -> int:
    parser = argparse.ArgumentParser(description="Report a nightly's mutation of changed sunrise-core lines.")
    parser.add_argument("directory", type=pathlib.Path)
    parser.add_argument("--shards", type=int, required=True)
    parser.add_argument("--result", required=True)
    args = parser.parse_args()
    try:
        text, failures, warning = report(args.directory, args.shards, args.result)
    except (OSError, ValueError, KeyError, TypeError) as error:
        print(f"::error::Cannot read the shards' results: {error}")
        return 2
    append("GITHUB_STEP_SUMMARY", text)
    for failure in failures:
        print(f"::error title=Changed core mutation::{failure}")
    if warning:
        print(f"::warning title=Changed core mutation::{warning}")
    append("GITHUB_OUTPUT", f"measured={'false' if failures else 'true'}\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
