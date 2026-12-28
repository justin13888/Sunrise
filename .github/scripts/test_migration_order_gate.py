#!/usr/bin/env python3
"""The exit-code contract of `migration-order-gate.py`, over git repositories it
makes in a temp directory.

Run it with `python3 .github/scripts/test_migration_order_gate.py`.
"""

from __future__ import annotations

import os
import pathlib
import subprocess
import sys
import tempfile
import unittest

GATE = pathlib.Path(__file__).resolve().parent / "migration-order-gate.py"
MIGRATIONS = "crates/sunrise-storage/migrations"


class MigrationOrder(unittest.TestCase):
    def setUp(self) -> None:
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = pathlib.Path(tmp.name)
        self.git("init", "-q", "-b", "master")
        self.commit("0013_baseline.sql")
        self.commit("0014_tasks.sql")
        self.on_master()

    def git(self, *argv: str) -> None:
        identity = ["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"]
        subprocess.run(["git", "-C", str(self.root), *identity, *argv], check=True, capture_output=True)

    def commit(self, name: str) -> None:
        path = self.root / MIGRATIONS / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(f"-- {name}\n")
        self.git("add", ".")
        self.git("commit", "-q", "-m", name)

    def on_master(self) -> None:
        self.git("update-ref", "refs/remotes/origin/master", "HEAD")

    def head(self) -> str:
        argv = ["git", "-C", str(self.root), "rev-parse", "HEAD"]
        return subprocess.run(argv, check=True, capture_output=True, text=True).stdout.strip()

    def check(self, code: int, said: str, **event: str) -> None:
        # The run this test is part of may itself be a push to master.
        ours = ("GITHUB_EVENT_NAME", "GITHUB_REF", "PUSH_BEFORE")
        env = {k: v for k, v in os.environ.items() if k not in ours} | event
        argv = [sys.executable, str(GATE), "--root", str(self.root)]
        result = subprocess.run(argv, capture_output=True, text=True, env=env)
        self.assertEqual(result.returncode, code, result.stdout + result.stderr)
        self.assertIn(said, result.stdout)

    def test_the_next_number_passes(self) -> None:
        self.commit("0015_blocks.sql")
        self.check(0, "3 migrations, 1 new")

    def test_a_gap_passes(self) -> None:
        self.commit("0018_blocks.sql")
        self.check(0, "OK")

    def test_a_number_below_the_highest_fails(self) -> None:
        self.commit("0018_blocks.sql")
        self.on_master()
        self.commit("0016_notes.sql")
        self.check(1, "0016_notes.sql is new, but the base already has 0018")

    def test_the_number_of_the_highest_fails(self) -> None:
        self.commit("0014_notes.sql")
        self.check(1, "0014_notes.sql is new, but the base already has 0014")

    def test_two_new_files_with_one_number_fail(self) -> None:
        self.commit("0015_blocks.sql")
        self.commit("0015_notes.sql")
        self.check(1, "0015_blocks.sql and 0015_notes.sql share the number 0015")

    def test_an_uncommitted_file_is_read(self) -> None:
        (self.root / MIGRATIONS / "0014_notes.sql").write_text("--\n")
        self.check(1, "0014_notes.sql is new")

    def test_on_master_the_last_commit_is_checked(self) -> None:
        self.commit("0018_blocks.sql")
        self.commit("0016_notes.sql")
        self.on_master()
        self.check(1, "0016_notes.sql is new, but the base already has 0018")

    def check_push(self, code: int, said: str, before: str) -> None:
        self.on_master()
        push = {"GITHUB_EVENT_NAME": "push", "GITHUB_REF": "refs/heads/master"}
        self.check(code, said, **push, PUSH_BEFORE=before)

    def test_every_commit_of_a_push_is_checked(self) -> None:
        self.commit("0018_blocks.sql")
        before = self.head()
        self.commit("0016_notes.sql")
        self.commit("0019_places.sql")
        self.on_master()
        self.check(0, "OK")
        self.check_push(1, "0016_notes.sql is new, but the base already has 0018", before)

    def test_a_number_below_one_the_same_push_added_fails(self) -> None:
        before = self.head()
        self.commit("0018_blocks.sql")
        self.commit("0016_notes.sql")
        self.commit("0019_places.sql")
        self.check_push(1, "0016_notes.sql is new, but the base already has 0018", before)

    def test_a_push_in_order_passes(self) -> None:
        before = self.head()
        self.commit("0015_blocks.sql")
        self.commit("0018_notes.sql")
        self.check_push(0, "OK", before)

    def test_a_push_without_a_usable_previous_head_is_not_a_pass(self) -> None:
        self.commit("0015_blocks.sql")
        self.check_push(2, "PUSH_BEFORE is ''", "")
        self.check_push(2, "PUSH_BEFORE is 'HEAD^'", "HEAD^")
        self.check_push(2, "rev-parse", "1" * 40)

    def test_a_push_that_created_master_says_what_it_compares(self) -> None:
        self.commit("0015_blocks.sql")
        self.check_push(0, "::warning::migration-order: this push created master", "0" * 40)
        self.commit("0014_notes.sql")
        self.check_push(1, "0014_notes.sql is new", "0" * 40)

    def test_only_a_push_to_master_reads_the_previous_head(self) -> None:
        self.commit("0015_blocks.sql")
        self.check(0, "OK", GITHUB_EVENT_NAME="push", GITHUB_REF="refs/heads/topic")
        self.check(0, "OK", GITHUB_EVENT_NAME="pull_request", GITHUB_REF="refs/pull/1/merge")

    def test_a_missing_base_is_not_a_pass(self) -> None:
        self.git("update-ref", "-d", "refs/remotes/origin/master")
        self.check(2, "merge-base")

    def test_a_name_without_a_number_is_not_a_pass(self) -> None:
        self.commit("blocks.sql")
        self.check(2, "is not named")


if __name__ == "__main__":
    unittest.main()
