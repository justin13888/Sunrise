#!/usr/bin/env python3
"""Run one shard of `cargo mutants` in a shuffled order that a seed fixes.

Usage: mutants-sample.py <seed> <k/n> <directory> cargo mutants [option]...

The `mutants-shard` action runs it under `mutants-limit.py`, for a run that may
be stopped before its last mutant. cargo-mutants tests in source order, so such
a run would reach the first files and never the last. Its own `--shuffle` takes
no seed, so nobody could repeat one.

So this lists the mutants and cuts the list into batches of at most `BATCH`.
With `b` batches, each takes every `b`th mutant, so each reaches over the whole
list. The batches are shuffled by a hash of the seed and dealt to the `n`
shards. What was tested when the limit came is then a random sample of the whole
list, but for the batch the limit fell in, whose end was not reached. The same
seed on the same code gives the same order.

A batch is one run of cargo-mutants on its own `--shard`. Picking mutants by name
with `--re` does not work: 27.1.0 adds every struct field deletion to what matches.

Only the first batch builds and tests the unmutated code. The later ones get the
timeouts cargo-mutants would have derived from that. Each still copies the tree
and builds it anew, one to three minutes of the 45 or so a batch takes.

`<directory>/mutants.out` gets `mutants.json`, all this shard was given, before
the first batch, and `outcomes.json`, what it tested so far, after each one.
SIGINT, which is how the limit stops a run, goes to cargo-mutants as well, and
what that keeps is kept here.

Exits 0 when every mutant was tested, whatever the verdicts; with
cargo-mutants' own code when it could not measure; 1 when a batch ended well
and left a mutant out; and 130 when it was stopped.
"""

from __future__ import annotations

import hashlib
import json
import math
import pathlib
import re
import signal
import subprocess
import sys
import tomllib

# Small, because the batch the limit falls in is tested in source order.
BATCH = 10

# Everything caught, some missed, some timed out: each is a measurement.
MEASURED = (0, 2, 3)
BROKEN, USAGE, STOPPED = 1, 2, 130

stopped = False


def stop(_number: int, _frame: object) -> None:
    global stopped
    stopped = True


def call(argv: list[str], **options: object) -> tuple[int, str | None]:
    """The exit code and any captured stdout. A signal here does not cut the wait."""
    child = subprocess.Popen(argv, text=True, **options)
    out, _ = child.communicate()
    return child.returncode, out


def shuffled(count: int, seed: str) -> list[int]:
    """0 to `count` - 1, shuffled. By a hash, so that Python's version does not matter."""
    return sorted(range(count), key=lambda number: hashlib.sha256(f"{seed} {number}".encode()).digest())


def timeouts(baseline: dict, config: dict) -> list[str]:
    """The limits cargo-mutants derives from the unmutated run, to pass where it skips that."""
    took = {phase["phase"]: phase["duration"] for phase in baseline["phase_results"]}
    test = max(took["Test"] * config["timeout_multiplier"], config["minimum_test_timeout"])
    build = took["Build"] * config["build_timeout_multiplier"]
    return ["--baseline", "skip", "--timeout", str(math.ceil(test)), "--build-timeout", str(math.ceil(build))]


def write(path: pathlib.Path, value: object) -> None:
    part = path.with_suffix(".part")
    part.write_text(json.dumps(value))
    part.replace(path)


def sample(seed: str, shard: str, directory: pathlib.Path, command: list[str]) -> int:
    k, n = map(int, shard.split("/"))
    code, listed = call([*command, "--list", "--json"], stdout=subprocess.PIPE)
    if stopped or code:
        return STOPPED if stopped else code
    # Without the source text of each change, which is most of the listing.
    mutants = [{key: value for key, value in m.items() if key != "diff"} for m in json.loads(listed or "[]")]
    # As many batches for each shard, so that a short list is dealt out evenly.
    count = n * math.ceil(len(mutants) / (n * BATCH))
    batches = {number: mutants[number::count] for number in shuffled(count, seed)[k::n]}
    given = [mutant for batch in batches.values() for mutant in batch]
    print(f"Shuffled {len(mutants)} mutants with seed {seed}; shard {shard} was given {len(given)}.", flush=True)
    if not given:
        return 0
    out = directory / "mutants.out"
    out.mkdir(parents=True)
    write(out / "mutants.json", given)

    outcomes: list[dict] = []
    extra: list[str] = []
    for number, batch in batches.items():
        if not batch:
            continue
        into = directory / "batches" / str(number)
        into.mkdir(parents=True)
        part = ["--shard", f"{number}/{count}", "--sharding", "round-robin", "--output", str(into)]
        code, _ = call([*command, *extra, *part])
        left = into / "mutants.out" / "outcomes.json"
        outcomes += json.loads(left.read_text())["outcomes"] if left.exists() else []
        write(out / "outcomes.json", {"seed": seed, "outcomes": outcomes})
        if stopped:
            return STOPPED
        if code not in MEASURED:
            return code
        tested = {o["scenario"]["Mutant"]["name"] for o in outcomes if o["scenario"] != "Baseline"}
        if missing := [mutant["name"] for mutant in batch if mutant["name"] not in tested]:
            print(f"::error::cargo-mutants ended well and left out {len(missing)} of {len(batch)} mutants: {missing}")
            return BROKEN
        if not extra:
            config = tomllib.loads(pathlib.Path(".cargo/mutants.toml").read_text())
            extra = timeouts(outcomes[0], config)
    return 0


def main(argv: list[str]) -> int:
    if len(argv) < 4 or not re.fullmatch(r"\d+/[1-9]\d*", argv[1]):
        print("usage: mutants-sample.py <seed> <k/n> <directory> cargo mutants [option]...", file=sys.stderr)
        return USAGE
    for number in (signal.SIGINT, signal.SIGTERM):
        signal.signal(number, stop)
    return sample(argv[0], argv[1], pathlib.Path(argv[2]), argv[3:])


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
