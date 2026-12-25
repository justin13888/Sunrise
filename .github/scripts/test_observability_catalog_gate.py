#!/usr/bin/env python3
r"""The exit-code contract of `observability-catalog-gate.py`, as assertions.

Why this file exists
--------------------

This gate is unusual: it does not carry its own pattern, it *reads the
extraction command out of the document* and runs it. That is what keeps the
gate and the document from disagreeing, and it is also a second surface that
can rot — a marker that loses its `grep` line, a path that stops being a
directory, a `Last extracted` ref that names no commit. Each of those has
its own route to a red check, and the gate's own `--self-test` reaches none
of them: it runs `parse_blocks` and `compare` over one string literal and
never touches a tree, a repository or an exit code.

Both directions are here. `Rejects` pins every route to exit 1 —
undocumented name, retired name, wrong count, missing count sentence,
missing provenance, dead provenance, provenance the landing branch does
not reach, an unfetched base branch, unusable marker, wrong number of
blocks. `Accepts` pins what the comparison must ignore: the block's
two-column layout, its parenthesised asides, prose elsewhere in the
document, and a name that appears in a file the grep does not read. The
asides in particular are load-bearing — `sunrise_push_apns_total` carries
one today — and a gate that read them as names would be red on the tree it
was written against.

Fixtures are synthesised documents
----------------------------------

Every case builds a git repository holding one
`docs/06-server/observability.md` and a small source tree, and drives the
gate with `--root`. The repository gets one real commit, because provenance
resolution asks git whether the `Last extracted` ref names a commit and
skips itself in a shallow clone — a fixture that could not answer would
retire half of what this gate does without failing.

Run it with `python3 .github/scripts/test_observability_catalog_gate.py`.
"""

from __future__ import annotations

import json
import os
import pathlib
import subprocess
import sys
import tempfile
import unittest

GATE = pathlib.Path(__file__).resolve().parent / "observability-catalog-gate.py"

CLEAN = 0
VIOLATION = 1
COULD_NOT_RUN = 2

DOC = "docs/06-server/observability.md"
CATALOGUE = "docs/06-server/metrics.md"
ALERTS = "deploy/helm/sunrise-server/files/alerts.yaml"
DASHBOARD = "deploy/helm/sunrise-server/files/dashboard.json"
SOURCE_DIR = "src"

EVENT_MARKER = (
    "<!-- Extracted from the tree; do not edit by hand. Re-run and reconcile:\n"
    "     grep -rhoE 'ev = \"srv\\.[a-z0-9_.]+\"' {path} | sort -u\n"
    "{provenance} -->"
)
METRIC_MARKER = (
    "<!-- Extracted from the tree; do not edit by hand. Re-run and reconcile:\n"
    "     grep -rhoE '\"sunrise_[a-z0-9_]+\"' {path} | sort -u\n"
    "{provenance} -->"
)

# The source the document's own command is run over.
SOURCE = '''
pub fn start() {
    tracing::info!(ev = "srv.start", "up");
    tracing::info!(ev = "srv.stop", "down");
    counter("sunrise_a_total");
    counter("sunrise_b_total");
}
'''


ROW_A = "| `sunrise_a_total` | counter | `scope` | current | A. |"
ROW_B = "| `sunrise_b_total` | counter | — | current | B. |"


def catalogue(*rows: str, alerts: str = "`SunriseA`") -> str:
    """A `metrics.md` in the shape the real one has."""
    return (
        "# Metrics\n\n## Label allowlist\n\n| Label | Values | Bound |\n|---|---|---|\n"
        "| `scope` | `ip`, `device` | 2 |\n| `status` | three digits | 15 |\n\n"
        "## Catalogue\n\n| Metric | Type | Labels | Status | Meaning |\n|---|---|---|---|---|\n"
        + "\n".join(rows)
        + f"\n\n## Alerts\n\n- {alerts}\n"
    )


def rules(query: str = 'rate(sunrise_a_total{scope=~"ip|device"}[5m]) > 0') -> str:
    return (
        "groups:\n  - name: a\n    rules:\n      - alert: SunriseA\n        expr: >-\n"
        f"          {query}\n        for: 5m\n        annotations:\n          summary: sunrise_not_a_query\n"
    )


def board(query: str = "sum(rate(sunrise_b_total[5m]))") -> str:
    return json.dumps({"title": "Board", "panels": [{"title": "Panel", "targets": [{"expr": query}]}]})


class GateCase(unittest.TestCase):
    """One temp repository per test, holding one document and one source tree."""

    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.tmp = pathlib.Path(self._tmp.name)
        self.addCleanup(self._tmp.cleanup)
        self.repo = self.tmp / "repo"
        self.repo.mkdir()
        self._git("init", "-q")
        self._git("config", "commit.gpgsign", "false")
        self._git("config", "user.email", "gate@example.invalid")
        self._git("config", "user.name", "Gate")
        self.write(f"{SOURCE_DIR}/lib.rs", SOURCE)
        self.write(CATALOGUE, catalogue(ROW_A, ROW_B))
        self.write(ALERTS, rules())
        self.write(DASHBOARD, board())
        self._git("commit", "-qm", "fixture")
        self.head = subprocess.run(
            ["git", "-C", str(self.repo), "rev-parse", "HEAD"],
            capture_output=True,
            text=True,
            check=True,
        ).stdout.strip()[:7]

    def _git(self, *args: str) -> None:
        subprocess.run(
            ["git", "-C", str(self.repo), *args], check=True, capture_output=True, text=True
        )

    def write(self, rel: str, text: str) -> None:
        path = self.repo / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
        self._git("add", "--", rel)

    def document(
        self,
        *,
        ev_count: str = "2",
        ev_names: str = "srv.start                        srv.stop",
        ev_marker: str | None = None,
        metric_count: str = "2",
        metric_names: str = "sunrise_a_total\nsunrise_b_total",
        metric_marker: str | None = None,
        path: str = SOURCE_DIR,
        ref: str | None = None,
        tail: str = "",
    ) -> None:
        """Write a document in the shape `observability.md` really has."""
        provenance = "     Last extracted: {ref}".format(ref=self.head if ref is None else ref)
        if ref == "":
            provenance = "     (no provenance)"
        first = EVENT_MARKER if ev_marker is None else ev_marker
        second = METRIC_MARKER if metric_marker is None else metric_marker
        self.write(
            DOC,
            "# Observability\n\n"
            f"The {ev_count} `ev` names the server emits, complete:\n\n"
            + first.format(path=path, provenance=provenance)
            + f"\n\n```\n{ev_names}\n```\n\n"
            f"{metric_count} metric names, and one an earlier revision listed:\n\n"
            + second.format(path=path, provenance=provenance)
            + f"\n\n```\n{metric_names}\n```\n{tail}",
        )

    def commit(self, rel: str, text: str) -> str:
        """Commit one more file on the current branch, returning its short SHA."""
        self.write(rel, text)
        self._git("commit", "-qm", rel)
        return subprocess.run(
            ["git", "-C", str(self.repo), "rev-parse", "--short=7", "HEAD"],
            capture_output=True,
            text=True,
            check=True,
        ).stdout.strip()

    def run_gate(self, *args: str, base_ref: str | None = None) -> subprocess.CompletedProcess:
        # CI sets `GITHUB_BASE_REF` on pull requests, and this file runs there
        # too: the fixture repository has no `origin`, so it is cleared unless
        # a case sets it on purpose.
        env = {k: v for k, v in os.environ.items() if k != "GITHUB_BASE_REF"}
        if base_ref is not None:
            env["GITHUB_BASE_REF"] = base_ref
        return subprocess.run(
            [sys.executable, str(GATE), "--root", str(self.repo), *args],
            capture_output=True,
            text=True,
            cwd=self.tmp,
            env=env,
        )

    def assert_code(self, result: subprocess.CompletedProcess, code: int, *fragments: str) -> None:
        output = result.stdout + result.stderr
        self.assertEqual(
            result.returncode, code, f"expected exit {code}, got {result.returncode}:\n{output}"
        )
        for fragment in fragments:
            self.assertIn(fragment, output)


class SelfTest(GateCase):
    """The parse and compare rules, asserted before the gate reads a tree."""

    def test_the_self_test_passes_alone(self):
        result = subprocess.run(
            [sys.executable, str(GATE), "--self-test"], capture_output=True, text=True
        )
        self.assertEqual(result.returncode, CLEAN, result.stdout + result.stderr)
        self.assertIn("OK: observability-catalog self-test clean", result.stdout)

    def test_the_self_test_runs_as_a_precondition_of_a_check(self):
        self.document()
        self.assertIn("OK: observability-catalog self-test clean", self.run_gate().stdout)


class Clean(GateCase):
    """What a passing run says, and that it says both tallies."""

    def test_two_blocks_that_agree_with_the_tree_exit_zero(self):
        self.document()
        self.assert_code(
            self.run_gate(),
            CLEAN,
            "observability-catalog: event block — 2 listed, 2 in `src`.",
            "observability-catalog: metric block — 2 listed, 2 in `src`.",
            "OK: observability-catalog clean.",
        )


class Rejects(GateCase):
    """Every route to exit 1, each with the sentence it prints."""

    def test_a_name_in_the_tree_and_not_in_the_block(self):
        # The live drift: `sunrise_relay_batch_duplicate_total` reached the
        # code and the catalogue still read complete.
        self.document(metric_count="1", metric_names="sunrise_a_total")
        self.assert_code(
            self.run_gate(),
            VIOLATION,
            "`sunrise_b_total` is in the tree and not in the metric block.",
            "move `Last extracted` to the commit you reconciled against",
        )

    def test_a_name_in_the_block_and_not_in_the_tree(self):
        # The other direction: a catalogue still advertising something the
        # source dropped. One diff, both ways, or half the rot is invisible.
        self.document(metric_count="3", metric_names="sunrise_a_total\nsunrise_b_total\nsunrise_gone_total")
        self.assert_code(
            self.run_gate(),
            VIOLATION,
            "`sunrise_gone_total` is in the metric block and not in the tree.",
        )

    def test_a_count_sentence_that_disagrees_with_its_block(self):
        # What actually rotted: the reader takes the block as complete on the
        # numeral alone, so the numeral is checked.
        self.document(ev_count="24")
        self.assert_code(
            self.run_gate(), VIOLATION, "the prose says 24 event names and the block lists 2."
        )

    def test_a_missing_count_sentence(self):
        self.write(
            DOC,
            "# Observability\n\nNo count here.\n\n"
            + EVENT_MARKER.format(path=SOURCE_DIR, provenance=f"     Last extracted: {self.head}")
            + "\n\n```\nsrv.start\nsrv.stop\n```\n\n"
            "2 metric names, and one more:\n\n"
            + METRIC_MARKER.format(path=SOURCE_DIR, provenance=f"     Last extracted: {self.head}")
            + "\n\n```\nsunrise_a_total\nsunrise_b_total\n```\n",
        )
        self.assert_code(
            self.run_gate(), VIOLATION, "no sentence states how many event names the block holds."
        )

    def test_a_marker_with_no_provenance(self):
        self.document(ref="")
        self.assert_code(
            self.run_gate(), VIOLATION, "the marker carries no `Last extracted:` commit."
        )

    def test_provenance_that_names_no_commit(self):
        # Without this the ref decays into a decorative string, which is what
        # it was before the gate existed.
        self.document(ref="deadbee")
        self.assert_code(
            self.run_gate(), VIOLATION, "`Last extracted: deadbee` names no commit in this repository."
        )

    def test_provenance_on_a_branch_the_landing_ref_does_not_reach(self):
        # #485: `a3ea6453` existed only on a pull request branch. It resolved
        # while that pull request's checks ran, and the squash merge left
        # `master` naming a commit it did not have.
        self._git("switch", "-qc", "side")
        side = self.commit("side.txt", "only on the branch\n")
        self._git("switch", "-q", "-")
        self.document(ref=side)
        self.assert_code(
            self.run_gate(),
            VIOLATION,
            f"`Last extracted: {side}` is not reachable from `HEAD`",
            "Name a commit already on the base branch.",
        )

    def test_a_pull_requests_own_commit_is_not_on_its_base(self):
        # On a pull request `HEAD` reaches the branch's commits, so the base
        # branch is the ref that survives the merge.
        self._git("update-ref", "refs/remotes/origin/base", "HEAD")
        own = self.commit("own.txt", "the pull request's commit\n")
        self.document(ref=own)
        self.assert_code(
            self.run_gate(base_ref="base"),
            VIOLATION,
            f"`Last extracted: {own}` is not reachable from `refs/remotes/origin/base`",
        )

    def test_a_base_branch_that_was_not_fetched(self):
        # Without the base the reachability check cannot run, which must be red
        # rather than a quietly retired half of the provenance check.
        self.document()
        self.assert_code(
            self.run_gate(base_ref="absent"),
            VIOLATION,
            "the landing ref `refs/remotes/origin/absent` names no commit",
        )

    def test_a_landing_override_that_does_not_reach_the_provenance(self):
        # `--landing REF` replaces the default landing ref. `HEAD` reaches the
        # commit, so only the override can make this run red.
        self._git("update-ref", "refs/heads/landing", "HEAD")
        later = self.commit("later.txt", "after the landing ref\n")
        self.document(ref=later)
        self.assert_code(self.run_gate(), CLEAN, "OK: observability-catalog clean.")
        self.assert_code(
            self.run_gate("--landing", "landing"),
            VIOLATION,
            f"`Last extracted: {later}` is not reachable from `landing`",
        )

    def test_a_grep_path_that_is_not_a_directory(self):
        self.document(path="nowhere")
        self.assert_code(
            self.run_gate(),
            VIOLATION,
            "the marker greps `nowhere`, which is not a directory.",
        )

    def test_a_marker_that_names_no_extraction_command(self):
        self.document(
            ev_marker="<!-- Extracted from the tree; do not edit by hand.\n{provenance} -->",
        )
        self.assert_code(
            self.run_gate(),
            VIOLATION,
            "expected the two extracted blocks",
            "found 1",
            "names no `grep -rhoE '<pattern>' <path>` command",
        )

    def test_a_marker_with_no_fenced_block_after_it(self):
        self.write(
            DOC,
            "# Observability\n\nThe 2 `ev` names the server emits, complete:\n\n"
            + EVENT_MARKER.format(path=SOURCE_DIR, provenance=f"     Last extracted: {self.head}")
            + "\n\nProse where the block should be.\n",
        )
        self.assert_code(
            self.run_gate(), VIOLATION, "no fenced block follows the extraction marker."
        )

    def test_a_third_marked_block_has_to_be_named_here(self):
        # Two is the number this gate knows how to label. A third arriving
        # unannounced must be a red check rather than an unchecked block.
        self.document(
            tail="\nAnd a third:\n\n"
            + METRIC_MARKER.format(path=SOURCE_DIR, provenance="     Last extracted: 0123abc")
            + "\n\n```\nsunrise_a_total\n```\n"
        )
        self.assert_code(
            self.run_gate(),
            VIOLATION,
            "expected the two extracted blocks",
            "found 3",
            "a third arrived and needs naming here",
        )


class Accepts(GateCase):
    """What the comparison must ignore. A gate red on its own tree is useless."""

    def test_a_parenthesised_aside_beside_a_name(self):
        # `sunrise_push_apns_total` carries one today: defined and never
        # reached, said in the block itself.
        self.document(
            metric_names="sunrise_a_total\nsunrise_b_total          (LoggingProvider; never reached)"
        )
        self.assert_code(self.run_gate(), CLEAN, "OK: observability-catalog clean.")

    def test_provenance_on_the_pull_requests_base(self):
        self._git("update-ref", "refs/remotes/origin/base", "HEAD")
        self.commit("own.txt", "the pull request's commit\n")
        self.document()  # the fixture commit, which the base reaches
        self.assert_code(self.run_gate(base_ref="base"), CLEAN, "OK: observability-catalog clean.")

    def test_an_empty_base_ref_is_a_push_and_lands_on_head(self):
        # GitHub sets `GITHUB_BASE_REF` to the empty string on push events.
        self.document(ref=self.commit("later.txt", "on the default branch\n"))
        self.assert_code(self.run_gate(base_ref=""), CLEAN, "OK: observability-catalog clean.")

    def test_the_blocks_two_column_layout(self):
        self.document(metric_names="sunrise_a_total          sunrise_b_total")
        self.assert_code(self.run_gate(), CLEAN, "OK: observability-catalog clean.")

    def test_a_name_in_the_documents_prose_is_not_in_the_block(self):
        # Only the fenced block is the catalogue. Naming a metric in a
        # sentence must not silently enrol it.
        self.document(tail="\nThe `sunrise_gone_total` counter was removed in 2025.\n")
        self.assert_code(self.run_gate(), CLEAN, "OK: observability-catalog clean.")

    def test_a_name_in_a_file_the_grep_does_not_read(self):
        # The extraction reads `.rs` files under the named path, which is
        # what the document's own `grep -r` does.
        self.write(f"{SOURCE_DIR}/notes.md", 'A note about "sunrise_gone_total".\n')
        self.document()
        self.assert_code(self.run_gate(), CLEAN, "OK: observability-catalog clean.")

    def test_a_name_outside_the_path_the_marker_greps(self):
        self.write("elsewhere/other.rs", 'counter("sunrise_gone_total");\n')
        self.document()
        self.assert_code(self.run_gate(), CLEAN, "OK: observability-catalog clean.")


class CouldNotRun(GateCase):
    """Exit 2 is "nothing was read", and must not read as a verdict."""

    def test_a_missing_document_is_a_failed_run(self):
        self.assert_code(
            self.run_gate(),
            COULD_NOT_RUN,
            f"cannot read {DOC}",
        )


class Catalogue(GateCase):
    """`metrics.md` against the source, and the shipped queries against it."""

    def setUp(self) -> None:
        super().setUp()
        self.document()

    def refused(self, *phrases: str) -> None:
        done = self.run_gate()
        self.assertEqual(done.returncode, VIOLATION, done.stdout + done.stderr)
        for phrase in phrases:
            self.assertIn(phrase, done.stdout)

    def test_the_fixture_is_clean(self) -> None:
        done = self.run_gate()
        self.assertEqual(done.returncode, CLEAN, done.stdout + done.stderr)
        self.assertIn("1 alert and 1 panel queries", done.stdout)

    def test_an_emitted_name_missing_from_the_catalogue(self) -> None:
        self.write(CATALOGUE, catalogue(ROW_A))
        self.refused("`sunrise_b_total` is in the source and not in the catalogue")

    def test_a_catalogued_name_nothing_emits(self) -> None:
        self.write(CATALOGUE, catalogue(ROW_A, ROW_B, ROW_B.replace("_b_", "_gone_")))
        self.refused("`sunrise_gone_total` is catalogued as current and is not in the source")

    def test_a_target_the_source_already_emits(self) -> None:
        self.write(CATALOGUE, catalogue(ROW_A, ROW_B.replace("current", "target")))
        self.refused("catalogued as a target, and the source emits it")

    def test_a_target_not_built_yet_is_fine(self) -> None:
        row = ROW_B.replace("_b_", "_later_").replace("current", "target")
        self.write(CATALOGUE, catalogue(ROW_A, ROW_B, row))
        self.assertEqual(self.run_gate().returncode, CLEAN)

    def test_a_process_metric_is_held_too(self) -> None:
        self.write(f"{SOURCE_DIR}/process.rs", 'fn p() { gauge("process_open_fds"); }')
        self.refused("`process_open_fds` is in the source and not in the catalogue")
        row = "| `process_*` | standard | — | current | The collector: `process_open_fds`. |"
        self.write(CATALOGUE, catalogue(ROW_A, ROW_B, row))
        self.assertEqual(self.run_gate().returncode, CLEAN)

    def test_a_shortened_name(self) -> None:
        self.write(CATALOGUE, catalogue(ROW_A, ROW_B.replace("`sunrise_b_total`", "`sunrise_b_total`, `_c_total`")))
        self.refused("`_c_total` is not a whole metric name")

    def test_an_alert_on_a_metric_that_does_not_exist(self) -> None:
        self.write(ALERTS, rules("sunrise_typo_total > 0"))
        self.refused("alerts.yaml: SunriseA: `sunrise_typo_total` is not in the catalogue")

    def test_a_panel_on_a_metric_that_does_not_exist(self) -> None:
        self.write(DASHBOARD, board("sunrise_typo_total"))
        self.refused("dashboard.json: Panel: `sunrise_typo_total` is not in the catalogue")

    def test_a_label_the_metric_does_not_have(self) -> None:
        self.write(ALERTS, rules('sunrise_b_total{scope="ip"} > 0'))
        self.refused("`sunrise_b_total` has no label `scope`")

    def test_grouping_by_a_label_no_metric_has(self) -> None:
        self.write(ALERTS, rules("sum by (job, tenant) (sunrise_a_total) > 0"))
        self.refused("the label `tenant` it groups by")

    def test_a_value_a_closed_label_never_takes(self) -> None:
        self.write(ALERTS, rules('sunrise_a_total{scope=~"device|user"} > 0'))
        self.refused("`scope` is never `user`")

    def test_a_histogram_is_read_by_its_series(self) -> None:
        self.write(f"{SOURCE_DIR}/h.rs", 'fn h() { observe("sunrise_h_seconds"); }')
        self.document(metric_count="3", metric_names="sunrise_a_total\nsunrise_b_total\nsunrise_h_seconds")
        row = "| `sunrise_h_seconds` | histogram (latency buckets) | — | current | H. |"
        self.write(CATALOGUE, catalogue(ROW_A, ROW_B, row))
        self.write(DASHBOARD, board("sum by (le) (rate(sunrise_h_seconds_bucket[5m]))"))
        self.assertEqual(self.run_gate().returncode, CLEAN)
        self.write(DASHBOARD, board("rate(sunrise_h_seconds[5m])"))
        self.refused("`sunrise_h_seconds` is no series of a histogram")

    def test_an_alert_the_catalogue_does_not_list(self) -> None:
        self.write(CATALOGUE, catalogue(ROW_A, ROW_B, alerts="`SunriseOther`"))
        self.refused("the alert `SunriseA` is in", "the alert `SunriseOther` is in")

    def test_a_missing_dashboard(self) -> None:
        (self.repo / DASHBOARD).unlink()
        self.refused("cannot be read")

    def test_rules_with_no_query(self) -> None:
        self.write(ALERTS, "groups: []\n")
        self.refused("no query was found, so none was checked")


if __name__ == "__main__":
    unittest.main(verbosity=2)
