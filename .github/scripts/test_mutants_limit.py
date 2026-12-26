#!/usr/bin/env python3
"""What `mutants-limit.py` reports and what it leaves running, as assertions.

A run cut short has its own code, 124, and nothing it started outlives it. The
cases run real processes, as the `mutants-shard` action does. Run it directly:
`python3 .github/scripts/test_mutants_limit.py`.
"""

from __future__ import annotations

import importlib.util
import os
import signal
import subprocess
import sys
import tempfile
import time
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
SCRIPT = os.path.join(HERE, "mutants-limit.py")

SPEC = importlib.util.spec_from_file_location("mutants_limit", SCRIPT)
limit = importlib.util.module_from_spec(SPEC)
sys.modules["mutants_limit"] = limit
SPEC.loader.exec_module(limit)

# Starts a sleeper in a process group of its own, as cargo-mutants does with
# `cargo`, names it in a file, and waits. `$2` is what it does on SIGINT.
PARENT = """
set -m
sleep 600 &
echo $! > "$1.part" && mv "$1.part" "$1"
trap "$2" INT
while :; do sleep 0.1; done
"""


def alive(pid: int) -> bool:
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    state = subprocess.run(["ps", "-o", "stat=", "-p", str(pid)], capture_output=True, text=True).stdout
    return bool(state.strip()) and not state.strip().startswith("Z")


class Limit(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.pid_file = os.path.join(tmp.name, "pid")

    def script(self, *argv: str) -> subprocess.CompletedProcess:
        return subprocess.run([sys.executable, SCRIPT, *argv], capture_output=True, text=True, timeout=120)

    def sleeper(self) -> int:
        with open(self.pid_file) as f:
            return int(f.read())

    def assert_stopped(self, pid: int):
        # A killed process can be listed for a moment more.
        for _ in range(100):
            if not alive(pid):
                return
            time.sleep(0.05)
        os.kill(pid, signal.SIGKILL)
        self.fail(f"process {pid} was left running")

    def test_a_command_that_ends_keeps_its_code(self):
        for code in (0, 2, 3, 4):
            with self.subTest(code):
                self.assertEqual(self.script("1m", "bash", "-c", f"exit {code}").returncode, code)

    def test_a_signal_is_not_the_limit(self):
        self.assertEqual(self.script("1m", "bash", "-c", "kill -KILL $$").returncode, 137)

    def test_the_limit_stops_a_command_and_what_it_started(self):
        ran = self.script("3s", "bash", "-c", PARENT, "parent", self.pid_file, "exit 9")
        self.assertEqual(ran.returncode, limit.CUT_SHORT, ran.stderr)
        self.assert_stopped(self.sleeper())

    def test_the_limit_stops_a_command_that_ignores_it(self):
        command = ["bash", "-c", PARENT, "parent", self.pid_file, ""]
        handlers = {n: signal.getsignal(n) for n in (signal.SIGINT, signal.SIGTERM)}
        try:
            self.assertEqual(limit.run(3, command, grace=0.5), limit.CUT_SHORT)
        finally:
            for number, handler in handlers.items():
                signal.signal(number, handler)
        self.assert_stopped(self.sleeper())

    def test_being_cancelled_stops_the_command(self):
        argv = [sys.executable, SCRIPT, "1h", "bash", "-c", PARENT, "parent", self.pid_file, ""]
        with subprocess.Popen(argv) as ran:
            for _ in range(600):
                if os.path.exists(self.pid_file):
                    break
                time.sleep(0.05)
            ran.terminate()
            self.assertEqual(ran.wait(60), 128 + signal.SIGTERM)
        self.assert_stopped(self.sleeper())

    def test_a_command_that_cannot_start_is_not_the_limit(self):
        self.assertEqual(self.script("1m", "/no/such/command").returncode, 127)

    def test_a_bad_call_is_not_the_limit(self):
        for argv in ([], ["5m"], ["5", "true"], ["0m", "true"], ["-1m", "true"], ["soon", "true"]):
            with self.subTest(argv):
                self.assertEqual(self.script(*argv).returncode, limit.USAGE)

    def test_the_units(self):
        self.assertEqual([limit.seconds(d) for d in ("90s", "300m", "2h")], [90, 18000, 7200])


if __name__ == "__main__":
    unittest.main()
