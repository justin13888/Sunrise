#!/usr/bin/env python3
"""Say what a nightly tested of `sunrise-core`'s changed lines, and what not.

Usage: mutants-core-report.py <directory> --shards <n> --result <result>

`ci.yml`'s `mutants-core-changed-report` job runs it over the shards' artifacts,
one subdirectory each. A shard leaves cargo-mutants' `mutants.json` (what it was
given) and `outcomes.json` (what it tested), or only its `revision.json` when it
was given nothing. A mutant in the first and not the second is untested: the
shard's time limit came first, or its build broke.

The report goes to the file `GITHUB_STEP_SUMMARY` names, and to stdout without
one: the counts, the survivors, and every untested mutant by name. Survivors
fail nothing, because no floor covers one day's changes.

`complete=true` goes to the file `GITHUB_OUTPUT` names only when every shard
reported, the shards' job succeeded (`--result`), and no mutant was left
untested. The job's last step fails on anything else, so that a run cut short is
not green. Exits 0 once the report is written: `mutants-core-base.py` moves the
base only past a night whose report was. Exits 2 for artifacts it cannot read.
"""

from __future__ import annotations

import argparse
import json
import os
import pathlib
import sys

CAUGHT, MISSED, TIMEOUT, UNVIABLE = "CaughtMutant", "MissedMutant", "Timeout", "Unviable"
VERDICTS = (CAUGHT, MISSED, TIMEOUT, UNVIABLE)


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


def report(directory: pathlib.Path, shards: int, result: str) -> tuple[str, bool]:
    """The report in Markdown, and whether every mutant was tested."""
    found = sorted(path for path in directory.iterdir() if path.is_dir()) if directory.is_dir() else []
    if len(found) > shards:
        raise ValueError(f"{len(found)} shards reported and {shards} were expected")
    verdicts: dict[str, str | None] = {}
    for shard in found:
        verdicts |= shard_verdicts(shard)
    by = {v: sorted(name for name, got in verdicts.items() if got == v) for v in (*VERDICTS, None)}
    untested, lost = by[None], shards - len(found)
    tested = len(verdicts) - len(untested)
    complete = not untested and not lost and result == "success"

    lines = [f"Tested {tested} of {len(verdicts)} mutants of changed `sunrise-core` lines."]
    if untested:
        lines.append(f"**{len(untested)} were not tested.** They are named below, and no later night tests them")
        lines.append("unless their lines change again or a shard of this run failed.")
    if lost:
        lines.append(f"**{lost} of {shards} shards left no result**, so their mutants are not counted here.")
    if result != "success":
        lines.append(f"**The shards' job ended in `{result}`**, so the next nightly tests these lines again.")
    counts = f"Caught {len(by[CAUGHT])}, missed {len(by[MISSED])}, timed out {len(by[TIMEOUT])}"
    lines += ["", f"{counts}, did not build {len(by[UNVIABLE])}."]
    lines += listing("Missed", by[MISSED]) + listing("Timed out", by[TIMEOUT]) + listing("Not tested", untested)
    return "\n".join(lines) + "\n", complete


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
        text, complete = report(args.directory, args.shards, args.result)
    except (OSError, ValueError, KeyError, TypeError) as error:
        print(f"::error::Cannot read the shards' results: {error}")
        return 2
    append("GITHUB_STEP_SUMMARY", text)
    append("GITHUB_OUTPUT", f"complete={'true' if complete else 'false'}\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
