#!/usr/bin/env python3
"""Run a command for at most so long, then stop it and everything it started.

Usage: mutants-limit.py <duration> <command> [argument]...

`<duration>` is a whole number of `s`, `m` or `h`, e.g. `300m`. The
`mutants-shard` action runs `cargo mutants` under it.

Exits 124 when the limit ran out, and otherwise with the command's own code, or
128 and the signal's number when a signal ended it. 124 is the only code that
says "cut short", so the caller can tell that from a run that broke.

At the limit the command gets SIGINT, which cargo-mutants answers by stopping
its child and keeping the outcomes it has. After `GRACE` seconds, or once the
command is gone, whatever is left of its session is killed. A session and not a
process group, because cargo-mutants gives each `cargo` a group of its own.

`timeout` is not used, because it reported a cut-short run as a broken one. On
the runner image of 2026-12-25 `timeout --signal=INT --kill-after=1m 100m`
exited 137 a quarter of a second after the limit, with no minute between, and
left the running `cargo` and `rustc` for the runner to clean up (run
51820088346).
"""

from __future__ import annotations

import os
import re
import signal
import subprocess
import sys

CUT_SHORT = 124
USAGE = 2

# How long the command has to stop by itself. cargo-mutants needs under a second.
GRACE = 60

UNITS = {"s": 1, "m": 60, "h": 3600}


def seconds(duration: str) -> int:
    match = re.fullmatch(r"([1-9]\d*)([smh])", duration)
    if not match:
        raise ValueError(f"not a duration such as 300m: {duration!r}")
    return int(match[1]) * UNITS[match[2]]


def signal_group(leader: int, number: int) -> None:
    try:
        os.killpg(leader, number)
    except ProcessLookupError:
        pass


def kill_session(leader: int) -> None:
    """SIGKILL every process in the session `leader` started."""
    # Twice, because a process can start another between the listing and the kill.
    for _ in range(2):
        listed = subprocess.run(["ps", "-A", "-o", "pid="], check=True, capture_output=True, text=True)
        for pid in map(int, listed.stdout.split()):
            try:
                if os.getsid(pid) == leader:
                    os.kill(pid, signal.SIGKILL)
            except (ProcessLookupError, PermissionError):
                continue


def interrupted(number: int, _frame: object) -> None:
    sys.exit(128 + number)


def run(limit: int, command: list[str], grace: float = GRACE) -> int:
    try:
        child = subprocess.Popen(command, start_new_session=True)
    except OSError as error:
        print(f"mutants-limit: {error}", file=sys.stderr)
        return 127
    # A cancelled job signals this process, and its session is not the child's.
    for number in (signal.SIGINT, signal.SIGTERM):
        signal.signal(number, interrupted)
    done = False
    try:
        code = child.wait(limit)
        done = True
        return code if code >= 0 else 128 - code
    except subprocess.TimeoutExpired:
        signal_group(child.pid, signal.SIGINT)
        try:
            child.wait(grace)
        except subprocess.TimeoutExpired:
            pass
        return CUT_SHORT
    finally:
        if not done:
            kill_session(child.pid)
            child.wait()


def main(argv: list[str]) -> int:
    try:
        limit = seconds(argv[0])
        command = argv[1:]
        command[0]
    except (IndexError, ValueError) as error:
        print(f"mutants-limit: {error}; usage: mutants-limit.py <duration> <command>...", file=sys.stderr)
        return USAGE
    return run(limit, command)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
