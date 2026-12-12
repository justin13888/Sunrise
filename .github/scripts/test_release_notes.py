#!/usr/bin/env python3
"""What `release-notes.py` posts, through the process boundary `release.yml` uses.

Why this file exists
--------------------

`core-v0.2.0`'s `release` job failed with `body is too long (maximum is
125000 characters)` (#1412): about 1,090 commits since `v0.1.0-rc.1` made
~102,000 characters of changelog, and GitHub appended ~89,000 more of its own
pull-request list. The case below of that size must stay under the limit, and
the artifacts and checksums block must survive every cut, because a Release
that cannot say what it ships is the one thing worse than a long one.

The workflow half is asserted too: the body `release-notes.py` measures is the
body posted only while the create call does not ask GitHub to append its list
again (`generate_release_notes`), and while the notes step actually runs the
script.

Run it with `mise run gate-contracts`, or directly:
`python3 .github/scripts/test_release_notes.py`.
"""

from __future__ import annotations

import pathlib
import re
import subprocess
import sys
import tempfile
import unittest

HERE = pathlib.Path(__file__).resolve().parent
SCRIPT = HERE / "release-notes.py"
WORKFLOW = HERE.parent / "workflows" / "release.yml"

LIMIT = 125_000
URL = "https://github.com/o/r/compare/v0.1.0-rc.1...core-v0.2.0"

ARTIFACTS = (
    "## Artifacts\n\n### CLI and server\n\n`sunrise-0.2.0-<target>.tar.gz` holds the CLI.\n\n"
    "### Checksums\n\n```\n"
    + "".join(f"{i:064x}  sunrise-0.2.0-target{i}.tar.gz\n" for i in range(4))
    + "```\n"
)


def item(n: int, kind: str = "feat", width: int = 80) -> str:
    subject = f"{kind}(core): change number {n} ".ljust(width, "x")
    return f"- {subject} (#{n}) ({n:07x})\n"


def changelog(count: int, *, breaking: int = 0, width: int = 80) -> str:
    """changelog.sh's shape: a breaking change is listed under `Breaking
    changes` and again under its own type."""
    out = "Changes since [`v0.1.0-rc.1`](https://github.com/o/r/releases/tag/v0.1.0-rc.1).\n\n"
    if breaking:
        out += "### Breaking changes\n\n" + "".join(item(n, width=width) for n in range(breaking)) + "\n"
    half = count // 2
    out += "### Features\n\n" + "".join(item(n, width=width) for n in range(half)) + "\n"
    out += "### Fixes\n\n" + "".join(item(n, "fix", width) for n in range(half, count)) + "\n"
    return out


def generated(count: int) -> str:
    return (
        "<!-- Release notes generated using configuration in .github/release.yml at core-v0.2.0 -->\n\n"
        "## What's Changed\n"
        + "".join(f"* feat: change {n} by @someone in https://github.com/o/r/pull/{n}\n" for n in range(count))
        + f"\n**Full Changelog**: {URL}\n"
    )


class Script(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.tmp = pathlib.Path(self._tmp.name)
        self.addCleanup(self._tmp.cleanup)

    def run_script(self, changes: str, *, gen: str | None = None, budget: int | None = None, artifacts: str = ARTIFACTS):
        (self.tmp / "CHANGES.md").write_text(changes, encoding="utf-8")
        (self.tmp / "ARTIFACTS.md").write_text(artifacts, encoding="utf-8")
        args = ["--changes", "CHANGES.md", "--artifacts", "ARTIFACTS.md", "--more-url", URL]
        if gen is not None:
            (self.tmp / "GENERATED.md").write_text(gen, encoding="utf-8")
            args += ["--generated", "GENERATED.md"]
        if budget is not None:
            args += ["--budget", str(budget)]
        return subprocess.run(
            [sys.executable, str(SCRIPT), *args],
            capture_output=True,
            text=True,
            encoding="utf-8",
            cwd=self.tmp,
        )

    def ok(self, *args, **kwargs) -> str:
        result = self.run_script(*args, **kwargs)
        self.assertEqual(result.returncode, 0, result.stderr)
        return result.stdout

    # --- the failure #1412 records ---------------------------------------

    def test_core_v0_2_0_sized_range_fits_under_the_limit(self) -> None:
        changes = changelog(1090, breaking=20, width=85)
        gen = generated(1000)
        self.assertGreater(len(changes) + len(gen) + len(ARTIFACTS), LIMIT, "the fixture must reproduce the overflow")
        body = self.ok(changes, gen=gen)
        self.assertLessEqual(len(body), 100_000)
        self.assertIn(ARTIFACTS, body)
        self.assertRegex(body, r"… and \d+ more commits not listed here; see \[the full comparison\]\(" + re.escape(URL))
        self.assertIn("GitHub's pull-request list is left out", body)

    def test_default_budget_leaves_margin_under_the_limit(self) -> None:
        body = self.ok(changelog(5000, width=120))
        self.assertLessEqual(len(body), 100_000)

    # --- whole when it fits ----------------------------------------------

    def test_small_release_is_the_three_parts_unchanged(self) -> None:
        changes = changelog(10)
        gen = generated(5)
        body = self.ok(changes, gen=gen)
        self.assertEqual(body, changes + ARTIFACTS + "\n" + gen.strip("\n") + "\n")
        self.assertNotIn("more commit", body)

    def test_no_generated_file_and_empty_generated_file_are_the_same(self) -> None:
        changes = changelog(10)
        self.assertEqual(self.ok(changes), changes + ARTIFACTS)
        self.assertEqual(self.ok(changes, gen=""), changes + ARTIFACTS)

    # --- what goes first -------------------------------------------------

    def test_generated_list_goes_before_any_commit_does(self) -> None:
        changes = changelog(10)
        gen = generated(50)
        budget = len(changes) + len(ARTIFACTS) + 500
        body = self.ok(changes, gen=gen, budget=budget)
        self.assertTrue(body.startswith(changes + ARTIFACTS), "the changelog is whole")
        self.assertNotIn("What's Changed", body)
        self.assertIn(f"see [the full comparison]({URL})", body)
        self.assertLessEqual(len(body), budget)

    def test_cut_lands_on_a_whole_item_and_counts_the_rest(self) -> None:
        changes = changelog(200)
        budget = 6_000
        body = self.ok(changes, budget=budget)
        self.assertLessEqual(len(body), budget)
        self.assertTrue(body.endswith(ARTIFACTS), "the artifacts block is whole and last")
        head = body[: -len(ARTIFACTS)]
        shown = re.findall(r"^- .*\(([0-9a-f]{7})\)$", head, re.M)
        self.assertTrue(shown, "some commits are still listed")
        for line in head.splitlines():
            if line.startswith("- "):
                self.assertIn(line + "\n", changes, "no item is cut in the middle")
        more = int(re.search(r"… and (\d+) more commits", head).group(1))
        self.assertEqual(more, 200 - len(shown))
        self.assertTrue(head.startswith("Changes since"), "the opening line stays")

    def test_breaking_change_still_shown_under_its_type_is_not_counted_as_more(self) -> None:
        # Commits 0..9 are listed twice. A cut inside `Features` still shows
        # all of them once, so `more` counts only commits shown nowhere.
        changes = changelog(100, breaking=10)
        budget = len(ARTIFACTS) + 3_000
        body = self.ok(changes, budget=budget)
        head = body[: -len(ARTIFACTS)]
        shown = set(re.findall(r"^- .*\(([0-9a-f]{7})\)$", head, re.M))
        self.assertTrue({f"{n:07x}" for n in range(10)} <= shown)
        more = int(re.search(r"… and (\d+) more commits", head).group(1))
        self.assertEqual(more, 100 - len(shown))

    def test_no_section_heading_is_left_empty(self) -> None:
        changes = changelog(40)
        # Room for the whole Features section and the Fixes heading, but not
        # one Fixes item.
        cut = changes.index("### Fixes") + len("### Fixes\n\n") + 10
        more = "… and 20 more commits not listed here; see [the full comparison](" + URL + ").\n\n"
        budget = cut + len(ARTIFACTS) + len(more)
        body = self.ok(changes, budget=budget)
        self.assertNotIn("### Fixes", body)
        self.assertIn("… and 20 more commits", body)

    def test_one_commit_left_out_is_singular(self) -> None:
        # Items longer than the "more" line, so cutting one saves room.
        changes = changelog(10, width=200)
        last = item(9, "fix", 200)
        # Every line but the last item and the blank after it, plus the room
        # the script reserves for its "more" line (sized for all ten) and the
        # blank line before it.
        reserve = f"… and 10 more commits not listed here; see [the full comparison]({URL}).\n\n"
        budget = len(changes) - len(last) - 1 + len(reserve) + 1 + len(ARTIFACTS)
        body = self.ok(changes, budget=budget)
        self.assertIn("… and 1 more commit not listed here", body)

    def test_every_budget_around_a_cut_is_honoured(self) -> None:
        # Nine commits, so N has one digit whatever is cut and the space the
        # script reserves for its "more" line is exact rather than generous.
        # Budgets a few characters either side of the one where each item
        # just fits are where an unreserved separator would overflow.
        changes = changelog(9, width=100)
        more = len(f"… and 9 more commits not listed here; see [the full comparison]({URL}).\n\n")
        lines = changes.splitlines(keepends=True)
        for k in range(len(lines)):
            if not lines[k].startswith("- "):
                continue
            exact = len("".join(lines[: k + 1])) + 1 + more + len(ARTIFACTS)
            for budget in range(exact - 2, exact + 3):
                body = self.ok(changes, budget=budget)
                self.assertLessEqual(len(body), budget, f"budget {budget}")
                self.assertTrue(body.endswith(ARTIFACTS))

    def test_output_is_deterministic(self) -> None:
        changes, gen = changelog(1500, breaking=30), generated(1200)
        self.assertEqual(self.ok(changes, gen=gen), self.ok(changes, gen=gen))

    def test_length_counts_characters_not_bytes(self) -> None:
        changes = changelog(400).replace("x", "é")
        budget = 20_000
        body = self.ok(changes, budget=budget)
        self.assertLessEqual(len(body), budget)
        self.assertGreater(len(body.encode("utf-8")), budget, "a byte count would have cut further")

    # --- refusals --------------------------------------------------------

    def test_artifacts_that_cannot_fit_refuse_rather_than_post(self) -> None:
        result = self.run_script(changelog(5), budget=len(ARTIFACTS))
        self.assertEqual(result.returncode, 2)
        self.assertEqual(result.stdout, "")
        self.assertIn("artifacts part", result.stderr)

    def test_budget_over_githubs_limit_is_refused(self) -> None:
        result = self.run_script(changelog(5), budget=LIMIT + 1)
        self.assertEqual(result.returncode, 2)
        self.assertEqual(result.stdout, "")

    def test_missing_input_is_refused(self) -> None:
        result = subprocess.run(
            [sys.executable, str(SCRIPT), "--changes", "nope.md", "--artifacts", "nope.md", "--more-url", URL],
            capture_output=True,
            text=True,
            cwd=self.tmp,
        )
        self.assertEqual(result.returncode, 2)
        self.assertEqual(result.stdout, "")


class Workflow(unittest.TestCase):
    """The workflow posts the body the script measured, and nothing else."""

    @classmethod
    def setUpClass(cls) -> None:
        text = WORKFLOW.read_text(encoding="utf-8")
        cls.notes = cls.step(text, "Release notes")
        cls.create = cls.step(text, "Create release")

    @staticmethod
    def step(text: str, name: str) -> str:
        match = re.search(rf"^      - name: {re.escape(name)}\n(.*?)(?=^      - |^  [a-z#]|\Z)", text, re.M | re.S)
        assert match, f"release.yml has no `{name}` step"
        return match.group(1)

    @staticmethod
    def code(step: str) -> str:
        return "\n".join(line for line in step.splitlines() if not line.lstrip().startswith("#"))

    def test_notes_step_writes_notes_through_the_script(self) -> None:
        code = self.code(self.notes)
        self.assertIn(".github/scripts/release-notes.py", code)
        self.assertRegex(code, r"--more-url[^\n]*> NOTES\.md")
        self.assertIn("--generated GENERATED.md", code)
        self.assertIn("releases/generate-notes", code)

    def test_create_step_does_not_ask_github_to_append_its_list(self) -> None:
        code = self.code(self.create)
        self.assertNotIn("generate_release_notes", code)
        self.assertIn("body=@NOTES.md", code)


if __name__ == "__main__":
    unittest.main()
