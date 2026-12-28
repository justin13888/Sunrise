#!/usr/bin/env python3
"""What the two wrappers around `cargo mutants` make of a run, as assertions.

`.github/actions/mutants-shard/action.yml` is how CI runs a shard and
`mise.toml`'s `mutants` task is how a person does. Both turn cargo-mutants'
exit code and output directory into a verdict, and both can be wrong silently:
a shard that measured nothing goes green, or an earlier run's survivors are
reported as this one's.

The cases take each script out of the file that holds it and run it in a
temporary directory, with a `cargo` on PATH that leaves what cargo-mutants
would. Nothing is mutated. Run it directly:
`python3 .github/scripts/test_mutants_shard.py`.
"""

from __future__ import annotations

import os
import subprocess
import tempfile
import textwrap
import tomllib
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.join(HERE, "..", "..")
ACTION = os.path.join(ROOT, ".github", "actions", "mutants-shard", "action.yml")
MISE = os.path.join(ROOT, "mise.toml")

# cargo-mutants as a wrapper sees it: with mutants to test it makes
# `mutants.out` under `--output` with a file per outcome, all empty until a
# mutant is tested, and moves an older one aside. With none it makes nothing.
CARGO = """#!/usr/bin/env bash
while [ $# -gt 0 ]; do
  [ "$1" = --output ] && out="$2/mutants.out"
  [ "$1" = --shard ] && shard="$2"
  shift
done
if [ -n "${FAKE_MUTANTS:-}" ]; then
  [ -d "$out" ] && mv "$out" "$out.old"
  mkdir -p "$out"
  for f in caught missed timeout unviable; do : > "$out/$f.txt"; done
  echo "${PROPTEST_CASES:-full}" > "$out/cases"
  echo "${shard:-none}" > "$out/shard"
  [ -z "${FAKE_OUTCOME:-}" ] || echo "src/lib.rs:1:1: a mutant" > "$out/$FAKE_OUTCOME.txt"
fi
exit "${FAKE_RC:-0}"
"""
# Runs its command and then reports the limit as reached.
LIMIT = """#!/usr/bin/env bash
[ "$1" = 100m ] || exit 2
shift
"$@"
exit 124
"""
# Runs its command as the script does, on a directory of its own choosing, and
# leaves what that tested as the script's `outcomes.json`.
SAMPLE = """#!/usr/bin/env bash
echo "$1 $2 $3" > sampled
out="$3"
shift 3
"$@" --output "$out"
rc=$?
if [ -d "$out/mutants.out" ]; then
  echo '{"outcomes": [{"scenario": "Baseline"}'"${FAKE_OUTCOME:+, {\\"scenario\\": {\\"Mutant\\": {\\}\\}\\}}"']}' > "$out/mutants.out/outcomes.json"
fi
exit "$rc"
"""
# Only reads /proc/meminfo here, which macOS has not got.
AWK = "#!/usr/bin/env bash\necho 1024\n"
GIT = "#!/usr/bin/env bash\n"
STAMP = '#!/usr/bin/env bash\necho this-run > "$2"\n'


def action_script() -> str:
    """The last step's `run:` block, which is the last thing in the file."""
    with open(ACTION) as f:
        head, _, body = f.read().rpartition("\n      run: |\n")
    if not head:
        raise AssertionError(f"no `run: |` step in {ACTION}")
    return textwrap.dedent(body)


def mise_script() -> str:
    with open(MISE, "rb") as f:
        return tomllib.load(f)["tasks"]["mutants"]["run"]


class Wrapper(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.dir = tmp.name
        for path, text in {
            "bin/cargo": CARGO,
            "bin/awk": AWK,
            "bin/git": GIT,
            ".github/scripts/mutants-gate.py": STAMP,
            ".github/scripts/mutants-limit.py": LIMIT,
            ".github/scripts/mutants-sample.py": SAMPLE,
        }.items():
            self.write(path, text)
            os.chmod(os.path.join(self.dir, path), 0o755)

    def write(self, path: str, text: str):
        path = os.path.join(self.dir, path)
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "w") as f:
            f.write(text)

    def read(self, path: str) -> str:
        with open(os.path.join(self.dir, path)) as f:
            return f.read()

    def exists(self, path: str) -> bool:
        return os.path.exists(os.path.join(self.dir, path))

    def bash(self, script: str, **env: str) -> subprocess.CompletedProcess:
        self.write("step.sh", script)
        env = {**{k: v for k, v in os.environ.items() if k != "PROPTEST_CASES"}, **env}
        env["PATH"] = os.path.join(self.dir, "bin") + os.pathsep + env["PATH"]
        # GitHub's own invocation for `shell: bash`.
        argv = ["bash", "--noprofile", "--norc", "-eo", "pipefail", "step.sh"]
        return subprocess.run(argv, cwd=self.dir, env=env, capture_output=True, text=True)


class TheAction(Wrapper):
    OUT = "out/mutants/mutants.out"

    def shard(self, limit: str = "", **env: str) -> subprocess.CompletedProcess:
        inputs = {"CRATE": "sunrise-core", "SHARD": "0/6", "BASE": "abc", "TIME_LIMIT": limit, "GITHUB_RUN_ID": "77"}
        return self.bash(action_script(), **{**inputs, **env})

    def test_only_a_changed_lines_run_shortens_the_property_tests(self):
        """A whole crate is scored against a floor measured at full depth."""
        for changed_since, cases in (("abc", "8\n"), ("", "full\n")):
            with self.subTest(changed_since):
                self.shard(FAKE_MUTANTS="1", BASE=changed_since)
                self.assertEqual(self.read(f"{self.OUT}/cases"), cases)

    def test_a_limit_reached_before_any_mutant_was_tested_fails(self):
        ran = self.shard(limit="100m", FAKE_MUTANTS="1")
        self.assertEqual(ran.returncode, 1, ran.stdout + ran.stderr)
        self.assertIn("::error::", ran.stdout)

    def test_a_limit_reached_before_the_output_directory_fails(self):
        ran = self.shard(limit="100m")
        self.assertEqual(ran.returncode, 1, ran.stdout + ran.stderr)

    def test_a_limit_reached_with_any_outcome_succeeds(self):
        for outcome in ("caught", "missed", "timeout", "unviable"):
            with self.subTest(outcome):
                ran = self.shard(limit="100m", FAKE_MUTANTS="1", FAKE_OUTCOME=outcome)
                self.assertEqual(ran.returncode, 0, ran.stdout + ran.stderr)
                self.assertIn("::warning::", ran.stdout)
                self.assertEqual(self.read(f"{self.OUT}/revision.json"), "this-run\n")

    def test_only_a_limited_run_is_shuffled(self):
        """With one seed for every shard. A whole crate gets its shard itself."""
        self.shard(FAKE_MUTANTS="1")
        self.assertFalse(self.exists("sampled"))
        self.assertEqual(self.read(f"{self.OUT}/shard"), "0/6\n")
        self.shard(limit="100m", FAKE_MUTANTS="1", FAKE_OUTCOME="caught")
        self.assertEqual(self.read("sampled"), "77 0/6 out/mutants\n")
        self.assertEqual(self.read(f"{self.OUT}/shard"), "none\n")

    def test_a_killed_run_is_not_a_limit(self):
        ran = self.shard(FAKE_MUTANTS="1", FAKE_OUTCOME="caught", FAKE_RC="137")
        self.assertEqual(ran.returncode, 137)

    def test_survivors_and_timeouts_are_a_measurement(self):
        for rc in ("0", "2", "3"):
            with self.subTest(rc):
                ran = self.shard(FAKE_MUTANTS="1", FAKE_OUTCOME="missed", FAKE_RC=rc)
                self.assertEqual(ran.returncode, 0, ran.stdout + ran.stderr)

    def test_any_other_code_is_passed_on(self):
        ran = self.shard(FAKE_MUTANTS="1", FAKE_RC="4")
        self.assertEqual(ran.returncode, 4)

    def test_no_mutants_succeeds(self):
        ran = self.shard()
        self.assertEqual(ran.returncode, 0, ran.stdout + ran.stderr)
        self.assertFalse(self.exists(self.OUT))


class TheMiseTask(Wrapper):
    OUT = "out/mutants/sunrise-id-changed/mutants.out"

    def task(self, **env: str) -> subprocess.CompletedProcess:
        usage = {"usage_crate": "sunrise-id", "usage_shard": "", "usage_base": "abc"}
        return self.bash(mise_script(), **{**usage, **env})

    def test_only_a_changed_lines_run_shortens_the_property_tests(self):
        self.task(FAKE_MUTANTS="1")
        self.assertEqual(self.read(f"{self.OUT}/cases"), "8\n")
        self.task(FAKE_MUTANTS="1", usage_base="")
        self.assertEqual(self.read("out/mutants/sunrise-id/mutants.out/cases"), "full\n")

    def test_nothing_to_mutate(self):
        ran = self.task()
        self.assertEqual(ran.returncode, 0, ran.stderr)
        self.assertEqual(ran.stdout, "nothing to mutate\n")

    def test_nothing_to_mutate_after_an_earlier_run(self):
        """The earlier survivors are neither reported nor re-stamped."""
        self.write(f"{self.OUT}/revision.json", "earlier-run\n")
        self.write(f"{self.OUT}.old/revision.json", "older-run\n")
        ran = self.task()
        self.assertEqual(ran.returncode, 0, ran.stderr)
        self.assertEqual(ran.stdout, "nothing to mutate\n")
        self.assertFalse(self.exists(self.OUT))
        self.assertEqual(self.read(f"{self.OUT}.old/revision.json"), "earlier-run\n")

    def test_survivors_are_reported_and_stamped(self):
        ran = self.task(FAKE_MUTANTS="1", FAKE_OUTCOME="missed", FAKE_RC="2")
        self.assertEqual(ran.returncode, 0, ran.stderr)
        self.assertIn(f"{self.OUT}/missed.txt", ran.stdout)
        self.assertEqual(self.read(f"{self.OUT}/revision.json"), "this-run\n")

    def test_a_broken_run_fails(self):
        self.assertEqual(self.task(FAKE_MUTANTS="1", FAKE_RC="4").returncode, 4)


if __name__ == "__main__":
    unittest.main()
