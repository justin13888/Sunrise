#!/usr/bin/env python3
"""Which fuzz targets `fuzz-pr-plan.py` names for a change, as assertions.

The script's failure mode is silent: a target it never names gets no fuzzing
until the night, and every job is green (#1553). So the cases over this
repository's own `fuzz/` fail when a target can be started by no change to a
crate, or a crate `fuzz/` depends on starts none.

The rest run the script as the workflow does, in a temporary git repository, and
assert that a comparison it cannot make is a failure and never an empty plan.
Run it directly: `python3 .github/scripts/test_fuzz_pr_plan.py`.
"""

from __future__ import annotations

import importlib.util
import json
import os
import pathlib
import subprocess
import sys
import tempfile
import tomllib
import unittest

SCRIPT = pathlib.Path(__file__).resolve().with_name("fuzz-pr-plan.py")
ROOT = SCRIPT.parents[2]
SPEC = importlib.util.spec_from_file_location("fuzz_pr_plan", SCRIPT)
plan = importlib.util.module_from_spec(SPEC)
sys.modules["fuzz_pr_plan"] = plan
SPEC.loader.exec_module(plan)


class ThisRepository(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.fuzz = plan.Fuzz(str(ROOT))
        cls.every = set(cls.fuzz.names)
        listed = subprocess.run(["git", "ls-files", "-z", "crates"], cwd=ROOT, check=True, capture_output=True, text=True)
        cls.sources = [path for path in listed.stdout.split("\0") if path]

    def test_a_change_to_some_crate_starts_each_target(self):
        started = set().union(*map(self.fuzz.reached, self.sources))
        self.assertEqual(self.every - started, set(), "no change to a crate starts these targets")

    def test_each_crate_the_fuzz_package_depends_on_starts_a_target(self):
        for crate, directory in self.fuzz.crates.items():
            with self.subTest(crate=crate):
                files = [path for path in self.sources if path.startswith(directory + "/")]
                self.assertTrue(any(map(self.fuzz.reached, files)))

    def test_the_changes_that_were_missed(self):
        for path, targets in {
            "crates/sunrise-integrations/src/ical/time.rs": {"ical"},
            "crates/sunrise-domain/src/rrule.rs": {"annotate", "capture", "core_snapshot", "rrule"},
            "crates/sunrise-storage/src/lib.rs": {"core_snapshot"},
        }.items():
            with self.subTest(path=path):
                self.assertEqual(self.fuzz.reached(path), targets)

    def test_a_crate_of_through_is_a_dependency_of_the_crates_reading_it(self):
        for crate, readers in plan.THROUGH.items():
            for reader in readers:
                with self.subTest(crate=crate, reader=reader):
                    manifest = tomllib.loads((ROOT / self.fuzz.crates[reader] / "Cargo.toml").read_text())
                    self.assertIn(crate, manifest["dependencies"])

    def test_the_canonical_decoder_starts_what_decodes_through_it(self):
        reached = self.fuzz.reached("crates/sunrise-cbor/src/lib.rs")
        through = {"wire_frame", "pairing_messages", "recovery_blob", "device_cert"}
        self.assertLessEqual(through, reached)
        self.assertEqual(reached & {"annotate", "capture", "ical", "oauth_state", "rrule"}, set())

    def test_only_the_scoped_part_of_a_crate_starts_its_target(self):
        self.assertEqual(self.fuzz.reached("crates/sunrise-server/src/auth/oidc.rs"), {"oauth_state"})
        self.assertEqual(self.fuzz.reached("crates/sunrise-server/src/relay.rs"), set())

    def test_the_fuzz_directory(self):
        for path, targets in {
            "fuzz/Cargo.lock": self.every,
            "fuzz/Cargo.toml": self.every,
            "fuzz/fuzz_targets/shared.rs": self.every,
            "fuzz/fuzz_targets/ical.rs": {"ical"},
            "fuzz/seeds/ical/apple.ics": {"ical"},
            "fuzz/seeds/gone/x": set(),
            "fuzz/README.md": set(),
        }.items():
            with self.subTest(path=path):
                self.assertEqual(self.fuzz.reached(path), targets)

    def test_what_no_harness_compiles_starts_nothing(self):
        for path in (
            "crates/sunrise-core/tests/x.rs",
            "crates/sunrise-core/src/engine/tests/x.rs",
            "crates/sunrise-crypto/src/share_grant/tests.rs",
            "crates/sunrise-domain/README.md",
            "crates/sunrise-domain-extra/src/lib.rs",
            "crates/sunrise-cli/src/main.rs",
            "docs/README.md",
        ):
            with self.subTest(path=path):
                self.assertEqual(self.fuzz.reached(path), set())


MANIFEST = """
[package]
name = "f"
[dependencies]
libfuzzer-sys = "0.4"
sunrise-a = { path = "../crates/sunrise-a" }
sunrise-b = { path = "../crates/sunrise-b" }
[[bin]]
name = "one"
path = "fuzz_targets/one.rs"
[[bin]]
name = "two"
path = "fuzz_targets/two.rs"
"""


class AsTheWorkflowRunsIt(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.repo = pathlib.Path(tmp.name)
        self.git("init", "-q", "-b", "master")
        self.write("fuzz/Cargo.toml", MANIFEST)
        self.write("fuzz/fuzz_targets/one.rs", "//! Unlike `sunrise_b`.\nuse sunrise_a::x;\n")
        self.write("fuzz/fuzz_targets/two.rs", "fn f() { sunrise_b::y() }\n")
        self.write("crates/sunrise-b/src/old.rs", "one\ntwo\nthree\n")
        self.first = self.commit()

    def git(self, *argv: str) -> str:
        config = ["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false", "-c", "core.hooksPath=/dev/null"]
        ran = subprocess.run(["git", *config, *argv], cwd=self.repo, check=True, capture_output=True, text=True)
        return ran.stdout.strip()

    def write(self, path: str, text: str = "changed\n") -> None:
        file = self.repo / path
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(text)

    def commit(self, *paths: str) -> str:
        for path in paths:
            self.write(path)
        self.git("add", "-A")
        self.git("commit", "-q", "--allow-empty", "-m", "c")
        return self.git("rev-parse", "HEAD")

    def on_master(self) -> None:
        self.git("update-ref", "refs/remotes/origin/master", "HEAD")

    def run_script(self, event: str | None, before: str | None = None) -> subprocess.CompletedProcess:
        env = {k: v for k, v in os.environ.items() if k not in ("EVENT", "BEFORE")}
        env |= {k: v for k, v in (("EVENT", event), ("BEFORE", before)) if v is not None}
        return subprocess.run([sys.executable, SCRIPT], cwd=self.repo, env=env, capture_output=True, text=True)

    def assert_plan(self, targets: list[str], event: str, before: str | None = None) -> None:
        ran = self.run_script(event, before)
        self.assertEqual(ran.returncode, 0, ran.stderr)
        self.assertEqual(ran.stdout, f"targets={json.dumps(targets)}\n")

    def assert_refused(self, reason: str, event: str | None, before: str | None = None) -> None:
        ran = self.run_script(event, before)
        self.assertEqual((ran.returncode, ran.stdout), (1, ""))
        self.assertIn(reason, ran.stderr)

    def test_a_dispatched_branch_is_compared_with_where_it_left_master(self):
        self.on_master()
        self.commit("crates/sunrise-a/src/lib.rs")
        self.commit("docs/x.md")
        self.assert_plan(["one"], "workflow_dispatch")

    def test_what_a_branch_merged_from_master_is_not_its_change(self):
        self.git("switch", "-q", "-c", "topic")
        self.commit("crates/sunrise-a/src/lib.rs")
        self.git("switch", "-q", "master")
        self.commit("crates/sunrise-b/src/lib.rs")
        self.on_master()
        self.git("switch", "-q", "topic")
        self.git("merge", "-q", "--no-edit", "master")
        self.assert_plan(["one"], "workflow_dispatch")

    def test_a_dispatch_or_a_nightly_of_master_is_compared_with_its_parent(self):
        self.commit("crates/sunrise-b/src/lib.rs")
        self.on_master()
        for event in ("workflow_dispatch", "schedule"):
            with self.subTest(event=event):
                self.assert_plan(["two"], event)

    def test_a_push_of_several_commits_is_read_whole(self):
        self.commit("crates/sunrise-a/src/lib.rs")
        self.commit("crates/sunrise-b/src/lib.rs")
        self.on_master()
        self.assert_plan(["one", "two"], "push", self.first)

    def test_a_file_moved_between_crates_counts_in_both(self):
        self.write("crates/sunrise-a/src/new.rs", "one\ntwo\nthree\n")
        (self.repo / "crates/sunrise-b/src/old.rs").unlink()
        self.commit()
        self.assert_plan(["one", "two"], "push", self.first)

    def test_a_change_that_reaches_no_target_is_an_empty_plan(self):
        self.commit("docs/x.md")
        self.assert_plan([], "push", self.first)

    def test_a_push_without_a_usable_earlier_commit_is_refused(self):
        self.commit("crates/sunrise-a/src/lib.rs")
        for before in (None, "", "0" * 40, "HEAD^", "--stat"):
            with self.subTest(before=before):
                self.assert_refused("names no earlier commit", "push", before)
        self.assert_refused("git diff", "push", "1" * 40)

    def test_an_empty_comparison_is_refused(self):
        self.commit()
        self.assert_refused("no file differs", "push", self.first)

    def test_a_dispatch_without_master_is_refused(self):
        self.commit("crates/sunrise-a/src/lib.rs")
        self.assert_refused("merge-base", "workflow_dispatch")

    def test_a_checkout_without_the_parent_is_refused(self):
        self.assert_refused("HEAD^1", "schedule")

    def test_an_event_with_no_comparison_is_refused(self):
        for event in (None, "", "pull_request"):
            with self.subTest(event=event):
                self.assert_refused("no comparison is defined", event)

    def test_a_target_no_crate_can_start_is_refused(self):
        self.write("fuzz/fuzz_targets/two.rs", "// sunrise_b\n/* sunrise_b */ fn f() {}\n")
        self.commit()
        self.assert_refused("names no crate", "push", self.first)

    def test_a_target_naming_a_crate_the_manifest_lacks_is_refused(self):
        self.write("fuzz/fuzz_targets/two.rs", "use sunrise_c::y;\n")
        self.commit()
        self.assert_refused("sunrise-c", "push", self.first)

    def test_a_manifest_that_yields_no_safe_target_is_refused(self):
        for manifest, reason in (
            (MANIFEST.split("[[bin]]")[0], "no [[bin]] target"),
            (MANIFEST.replace('"two"', '"two; id"'), "outside"),
            ("[[bin", "Fuzz plan"),
        ):
            with self.subTest(reason=reason):
                self.write("fuzz/Cargo.toml", manifest)
                self.commit()
                self.assert_refused(reason, "push", self.first)


if __name__ == "__main__":
    unittest.main()
