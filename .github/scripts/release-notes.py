#!/usr/bin/env python3
"""Assemble a Release body that fits under GitHub's body limit.

Why this exists
---------------

GitHub refuses a Release whose body is longer than 125,000 characters, with
`Validation Failed (HTTP 422) ... body is too long`. `release.yml` used to post
`changelog.sh`'s output plus the artifacts block and ask GitHub to append its
own pull-request list (`generate_release_notes=true`), and none of the three
was bounded. The first core tag, `core-v0.2.0`, covered every commit since
`v0.1.0-rc.1` -- about 1,090 of them -- which came to ~102,000 characters of
changelog and ~89,000 of generated list, and its `release` job failed at the
last step, after the image and the chart were already published (#1412).

So the workflow now fetches GitHub's list itself (the `generate-notes`
endpoint) and this script decides what of the three parts goes in, so the body
it measures is the body that is posted.

What it keeps, in order of priority
-----------------------------------

1. The artifacts part (`--artifacts`): how to get and verify what shipped, and
   the `### Checksums` block. Always whole. If it alone, with the one line that
   points at the full history, cannot fit, the script refuses (exit 2) rather
   than posting a Release that cannot say what it ships.
2. The changes part (`--changes`): the opening line and `changelog.sh`'s
   sections. Whole when it fits. Otherwise it is cut at a list item, never in
   the middle of one, a section heading left with no item under it is dropped,
   and it ends in one line, `… and N more commits not listed here`, linking
   `--more-url`. N counts distinct commits: `changelog.sh` lists a breaking
   change under `Breaking changes` *and* under its type, and a commit still
   shown in one place is not "more".
3. GitHub's generated list (`--generated`, optional). Whole or not at all, and
   only when everything above is whole too: half a contributor list is worse
   than a link to the full comparison, which is what replaces it.

The body is the changes part, then the artifacts part, then the generated list
(or the line standing in for it) -- the order the Release had when GitHub
appended its list itself.

Determinism
-----------

The output is a function of the three files' text, the URL and the budget.
Length is `len()` of the decoded text, which counts code points, as GitHub's
limit does. The default budget, 100,000, leaves 25,000 characters of margin
under the limit for any difference in how the two count. `release.yml` hands
the body to `gh` as a file (`-F body=@NOTES.md`) rather than as one argument,
because Linux caps a single argument at 131,072 bytes and 100,000 characters
of multi-byte text can be more than that.

Usage
-----

    release-notes.py --changes CHANGES.md --artifacts ARTIFACTS.md \\
        [--generated GENERATED.md] --more-url URL [--budget N] > NOTES.md

A summary of what was cut goes to stderr. Exit 0 on success, 2 when the
required parts alone exceed the budget or the arguments are unusable.

The contract is `test_release_notes.py`; run it with `mise run gate-contracts`.
"""

from __future__ import annotations

import argparse
import pathlib
import re
import sys

# GitHub's limit on a Release body, in characters.
GITHUB_LIMIT = 125_000
DEFAULT_BUDGET = 100_000

# A changelog.sh list item ends in the commit's short hash in parentheses.
HASH = re.compile(r"\(([0-9a-f]{7,40})\)\s*$")


def more_line(count: int, url: str) -> str:
    noun = "commit" if count == 1 else "commits"
    return f"… and {count} more {noun} not listed here; see [the full comparison]({url}).\n\n"


def omitted_line(url: str) -> str:
    return (
        "GitHub's pull-request list is left out to keep these notes under "
        f"GitHub's size limit; see [the full comparison]({url}).\n"
    )


def _key(line: str) -> str:
    match = HASH.search(line)
    return match.group(1) if match else line


def cut_changes(changes: str, room: int, url: str) -> tuple[str, int]:
    """The longest prefix of `changes` ending at a whole item that fits in
    `room` together with its "N more" line, and N. N is 0 when it fits whole."""
    if len(changes) <= room:
        return changes, 0
    lines = changes.splitlines(keepends=True)
    items = [line for line in lines if line.startswith("- ")]
    total_keys = {_key(line) for line in items}
    # The "more" line's length depends on N only through its digits, so the
    # widest N bounds it; reserving that keeps the cut to one pass.
    # The one more character is the blank line that separates the last kept
    # item from it.
    reserve = len(more_line(len(total_keys), url)) + 1
    budget = room - reserve
    kept: list[str] = []
    used = 0
    for line in lines:
        if used + len(line) > budget:
            break
        kept.append(line)
        used += len(line)
    # Never end on a heading or a blank: a section is a prefix's last thing
    # only when its items were all cut, so dropping trailing headings and
    # blanks is what drops every empty section. The opening line above the
    # first heading is neither and stays.
    while kept and (not kept[-1].strip() or kept[-1].startswith("#")):
        kept.pop()
    shown = {_key(line) for line in kept if line.startswith("- ")}
    more = len(total_keys - shown)
    text = "".join(kept)
    if text and not text.endswith("\n"):
        text += "\n"
    if text:
        text += "\n"
    return text + more_line(more, url), more


def assemble(changes: str, artifacts: str, generated: str, url: str, budget: int) -> tuple[str, list[str]]:
    """The body, and what was left out (for the summary). Raises ValueError
    when the artifacts part cannot fit."""
    notes: list[str] = []
    generated = generated.strip("\n")
    generated_part = f"\n{generated}\n" if generated else ""
    if len(changes) + len(artifacts) + len(generated_part) <= budget:
        return changes + artifacts + generated_part, notes
    if generated_part:
        generated_part = "\n" + omitted_line(url)
        notes.append(f"left out GitHub's generated list ({len(generated)} characters)")
    floor = len(artifacts) + len(generated_part) + len(more_line(10**9, url)) + 1
    if floor > budget:
        raise ValueError(
            f"the artifacts part alone needs {floor} characters with its pointer line, over the budget of {budget}"
        )
    room = budget - len(artifacts) - len(generated_part)
    text, more = cut_changes(changes, room, url)
    if more:
        notes.append(f"left out {more} commits of the changelog")
    return text + artifacts + generated_part, notes


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--changes", required=True, type=pathlib.Path)
    parser.add_argument("--artifacts", required=True, type=pathlib.Path)
    parser.add_argument("--generated", type=pathlib.Path)
    parser.add_argument("--more-url", required=True)
    parser.add_argument("--budget", type=int, default=DEFAULT_BUDGET)
    try:
        args = parser.parse_args(argv)
    except SystemExit as exit_:
        return 2 if exit_.code else 0
    if not 0 < args.budget <= GITHUB_LIMIT:
        print(f"release-notes: --budget must be in 1..{GITHUB_LIMIT}, got {args.budget}", file=sys.stderr)
        return 2
    try:
        changes = args.changes.read_text(encoding="utf-8")
        artifacts = args.artifacts.read_text(encoding="utf-8")
        generated = args.generated.read_text(encoding="utf-8") if args.generated else ""
    except OSError as error:
        print(f"release-notes: {error}", file=sys.stderr)
        return 2
    try:
        body, notes = assemble(changes, artifacts, generated, args.more_url, args.budget)
    except ValueError as error:
        print(f"release-notes: {error}", file=sys.stderr)
        return 2
    sys.stdout.write(body)
    summary = "; ".join(notes) if notes else "nothing left out"
    print(f"release-notes: {len(body)} of {args.budget} characters; {summary}", file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
