#!/usr/bin/env python3
"""Name the fuzz targets a change reaches, for `ci.yml`'s `fuzz-pr-plan` job.

Usage: fuzz-pr-plan.py >> "$GITHUB_OUTPUT"

Prints `targets=<JSON array>` on stdout, and the comparison and each target's
reason on stderr. `fuzz-pr` runs one job for each name.

What picks a target
-------------------

The targets are the `[[bin]]` entries of `fuzz/Cargo.toml`. A changed file picks:

- in a crate, every target whose harness names that crate in its code. The
  crates are the manifest's path dependencies, so neither list is kept here;
- in a crate of `THROUGH`, also the targets that name a crate decoding with it;
- in a crate of `SCOPE`, nothing unless it is under the directory given there;
- a harness or a file under `fuzz/seeds/<target>/`, that target;
- any other Rust file or manifest under `fuzz/`, every target.

A crate's own tests, benches and Markdown pick nothing: no harness compiles them.

Everything a harness compiles would be the wrong rule. `sunrise-cbor` is under
all of them, and one change there would start every target. A crate no harness
names picks nothing here, and the nightly `fuzz` job runs every target.

What is compared
----------------

`HEAD` with the commit a push to `master` moved it from, with the commit where a
dispatched branch left `master`, and otherwise with `HEAD`'s first parent.

A comparison that cannot be made, or that finds no changed file, exits 1, and so
does a harness that names no crate or one the manifest lacks. An empty answer
therefore means the change was read and reaches no target.

Reads `EVENT` and, for a push, `BEFORE` from the environment.
"""

from __future__ import annotations

import json
import os
import re
import subprocess
import sys
import tomllib
from collections.abc import Mapping

# Crates that decode with another. The crates here turn bytes into values with
# `sunrise-cbor`; the others that depend on it are not fuzzed for that.
THROUGH = {"sunrise-cbor": ("sunrise-crypto", "sunrise-pairing", "sunrise-wire-protocol")}

# The part of a crate its harness drives, where that is a small part of it.
SCOPE = {"sunrise-server": "src/auth/"}

NOT_COMPILED = re.compile(r"(^|/)(tests|benches|examples|proptest-regressions)/|(^|/)tests\.rs$|\.md$")
COMMENT = re.compile(r"/\*.*?\*/|//[^\n]*", re.S)


class Refused(Exception):
    """The plan cannot be made. Never an empty plan."""


def git(repo: str, *argv: str) -> str:
    ran = subprocess.run(["git", *argv], cwd=repo, capture_output=True, text=True)
    if ran.returncode:
        raise Refused(f"git {' '.join(argv)} failed: {ran.stderr.strip()}")
    return ran.stdout


class Fuzz:
    """What `fuzz/` declares: each target's harness and the crates it names."""

    def __init__(self, repo: str):
        with open(os.path.join(repo, "fuzz", "Cargo.toml"), "rb") as f:
            manifest = tomllib.load(f)
        # Crate name to its directory, relative to the repository.
        self.crates = {
            name: os.path.normpath(os.path.join("fuzz", dep["path"]))
            for name, dep in manifest.get("dependencies", {}).items()
            if isinstance(dep, dict) and "path" in dep
        }
        self.harness: dict[str, str] = {}
        self.names: dict[str, set[str]] = {}
        for target in manifest.get("bin", []):
            name, path = target["name"], f"fuzz/{target['path']}"
            # The name reaches a shell command in `fuzz-pr`.
            if not re.fullmatch(r"[A-Za-z0-9_]+", name):
                raise Refused(f"fuzz/Cargo.toml: target {name!r} is outside [A-Za-z0-9_]+")
            with open(os.path.join(repo, path), encoding="utf-8") as f:
                code = COMMENT.sub("", f.read())
            named = {word.replace("_", "-") for word in re.findall(r"\bsunrise_\w+", code)}
            if not named:
                raise Refused(f"{path} names no crate, so no change to one can pick it")
            if named - set(self.crates):
                raise Refused(f"{path} names {sorted(named - set(self.crates))}, not in fuzz/Cargo.toml")
            self.harness[path], self.names[name] = name, named
        if not self.names:
            raise Refused("fuzz/Cargo.toml declares no [[bin]] target")

    def reached(self, path: str) -> set[str]:
        """The targets one changed file picks."""
        if path in self.harness:
            return {self.harness[path]}
        if path.startswith("fuzz/seeds/"):
            return {path.split("/")[2]} & set(self.names)
        if path.startswith("fuzz/"):
            return set(self.names) if path.endswith((".rs", ".toml", ".lock")) else set()
        for crate, directory in self.crates.items():
            if path.startswith(directory + "/"):
                inside = path[len(directory) + 1 :]
                if NOT_COMPILED.search(inside) or not inside.startswith(SCOPE.get(crate, "")):
                    return set()
                readers = {crate, *THROUGH.get(crate, ())}
                return {target for target, named in self.names.items() if named & readers}
        return set()


def base(repo: str, env: Mapping[str, str]) -> tuple[str, str]:
    """The commit to compare `HEAD` with, and why."""
    event = env.get("EVENT")
    if event == "push":
        before = env.get("BEFORE", "")
        if not re.fullmatch(r"[0-9a-f]{40,64}", before) or not before.strip("0"):
            raise Refused(f"the push names no earlier commit: BEFORE is {before!r}")
        return before, "where the push moved master from"
    if event == "workflow_dispatch":
        fork = git(repo, "merge-base", "origin/master", "HEAD").strip()
        if fork != git(repo, "rev-parse", "HEAD").strip():
            return fork, "where this branch left master"
    elif event != "schedule":
        raise Refused(f"no comparison is defined for EVENT {event!r}")
    return git(repo, "rev-parse", "--verify", "HEAD^1").strip(), "the first parent"


def changed(repo: str, since: str) -> list[str]:
    # A moved file counts where it was and where it is.
    listed = git(repo, "diff", "--name-only", "--no-renames", "-z", since, "HEAD", "--")
    paths = [path for path in listed.split("\0") if path]
    if not paths:
        raise Refused(f"no file differs between {since} and HEAD")
    return paths


def main() -> int:
    try:
        repo = git(".", "rev-parse", "--show-toplevel").strip()
        fuzz = Fuzz(repo)
        since, reason = base(repo, os.environ)
        paths = changed(repo, since)
    except (Refused, OSError, tomllib.TOMLDecodeError) as error:
        print(f"::error title=Fuzz plan::{error}", file=sys.stderr)
        return 1
    print(f"Comparing {since} ({reason}) with HEAD: {len(paths)} changed files.", file=sys.stderr)
    why: dict[str, str] = {}
    for path in paths:
        for target in fuzz.reached(path):
            why.setdefault(target, path)
    picked = [target for target in fuzz.names if target in why]
    for target in picked:
        print(f"  {target}: {why[target]}", file=sys.stderr)
    print(f"{len(picked)} of {len(fuzz.names)} targets.", file=sys.stderr)
    print(f"targets={json.dumps(picked)}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
