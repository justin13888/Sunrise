#!/usr/bin/env python3
"""Which jobs of `ci.yml` each trigger runs.

The rule: a dispatched run does what a push to `master` does, and runs the
nightly-only jobs too when its `nightly` input is set. A nightly-only job whose
`if:` names `workflow_dispatch` breaks it, because every branch check then
starts that job and waits behind it for a runner (#1526).

This reads each job's `if:` and `needs:` and evaluates them for each event, with
every job that runs succeeding. It knows the operators and names those
conditions use today and fails on any other, rather than guess.

Standard library only. Run it with `mise run gate-contracts`, or directly:
`python3 .github/scripts/test_ci_triggers.py`.
"""

from __future__ import annotations

import pathlib
import re
import unittest

WORKFLOW = pathlib.Path(__file__).resolve().parents[1] / "workflows" / "ci.yml"

# The jobs a push to `master` leaves to the night.
NIGHTLY_ONLY = {
    "bench-regression",
    "fuzz",
    "fuzz-plan",
    "mutants",
    "mutants-core-changed",
    "mutants-core-changed-plan",
    "mutants-gate",
    "sync-latency",
}

MASTER = "refs/heads/master"
BRANCH = "refs/heads/feat/x"

TOKEN = re.compile(
    r"\s*(?:(?P<op>\|\||&&|==|!=|!|\(|\))|(?P<text>'[^']*')"
    r"|(?P<call>always|cancelled|success)\(\)|(?P<name>[A-Za-z_][\w.-]*))"
)
OPERATORS = {"||": " or ", "&&": " and ", "!": " not "}


def parse(text: str) -> dict[str, tuple[str, list[str]]]:
    """Each job's `if:` expression, empty when it has none, and its `needs:`."""
    blocks = re.split(r"^  ([\w-]+):[ ]*$", text.split("\njobs:\n", 1)[1], flags=re.M)
    parsed = {}
    for job, body in zip(blocks[1::2], blocks[2::2]):
        keys = {}
        for key in ("if", "needs"):
            # The value, and the deeper-indented lines that continue it.
            found = re.findall(rf"^    {key}:(.*(?:\n {{6,}}.*)*)", body, re.M)
            if len(found) > 1:
                raise ValueError(f"{job}: more than one `{key}:`")
            keys[key] = " ".join(found[0].split()) if found else ""
        condition = re.sub(r"^>-? ", "", keys["if"])
        condition = re.sub(r"^\$\{\{(.*)\}\}$", r"\1", condition)
        parsed[job] = condition.strip(), re.findall(r"[A-Za-z_][\w-]*", keys["needs"])
    return parsed


def evaluate(condition: str, names: dict[str, object], success: bool) -> bool:
    """A job's `if:`. Without a status function, GitHub also asks for success."""
    if re.search(r"![\w.'-]+(\(\))?\s*[!=]=", condition):
        # `!` binds tighter than `==` to GitHub, and looser as Python's `not`.
        raise ValueError(f"write `!(…)` around the comparison in {condition!r}")
    python, at, status = "", 0, False
    while at < len(condition):
        token = TOKEN.match(condition, at)
        if not token:
            raise ValueError(f"cannot read {condition[at:]!r} in {condition!r}")
        at = token.end()
        if token["op"]:
            python += OPERATORS.get(token["op"], token["op"])
        elif token["text"]:
            python += token["text"]
        elif token["call"]:
            status = True
            python += repr({"always": True, "cancelled": False, "success": success}[token["call"]])
        elif token["name"] in names:
            python += repr(names[token["name"]])
        else:
            raise ValueError(f"unknown name {token['name']!r} in {condition!r}")
    value = bool(eval(python, {"__builtins__": {}})) if python else True
    return value and (success or status)


def runs(jobs: dict[str, tuple[str, list[str]]], event: str, ref: str = MASTER, nightly: object = "") -> set[str]:
    """The jobs an event starts. `inputs.nightly` is empty unless dispatched."""
    names = {"github.event_name": event, "github.ref": ref, "inputs.nightly": nightly}
    ran: dict[str, bool] = {}
    healthy: dict[str, bool] = {}  # Whether the job and all its ancestors ran.

    def visit(job: str) -> bool:
        if job not in ran:
            condition, needs = jobs[job]
            for need in needs:
                visit(need)
            # A skipped job has no outputs. One that ran is taken to have found
            # work, so what depends on it runs.
            outputs = {
                name: "true" if ran.get(name.split(".")[1]) else ""
                for name in re.findall(r"needs\.[\w-]+\.outputs\.[\w-]+", condition)
            }
            success = all(healthy[n] for n in needs)
            ran[job] = evaluate(condition, names | outputs, success)
            healthy[job] = ran[job] and success
        return ran[job]

    return {job for job in jobs if visit(job)}


def broken_rules(jobs: dict[str, tuple[str, list[str]]]) -> list[str]:
    """What each trigger runs against the rule, one line for each breach."""
    push = runs(jobs, "push")
    schedule = runs(jobs, "schedule")
    pull = runs(jobs, "pull_request", "refs/pull/1/merge")
    rules = [("a push runs a nightly-only job", push & NIGHTLY_ONLY)]
    rules.append(("a pull request runs a job a push to master does not", pull - push))
    rules.append(
        ("schedule and push differ by other jobs than NIGHTLY_ONLY lists", (schedule - push) ^ NIGHTLY_ONLY)
    )
    for ref in (MASTER, BRANCH):
        default = runs(jobs, "workflow_dispatch", ref, False)
        full = runs(jobs, "workflow_dispatch", ref, True)
        rules.append((f"a default dispatch on {ref} and a push differ", default ^ push))
        rules.append((f"a nightly dispatch on {ref} is not push plus schedule", full ^ (push | schedule)))
    return [f"{rule}: {', '.join(sorted(found))}" for rule, found in rules if found]


class Triggers(unittest.TestCase):
    def setUp(self):
        self.text = WORKFLOW.read_text()
        self.jobs = parse(self.text)

    def test_every_trigger_runs_its_jobs(self):
        self.assertEqual(
            broken_rules(self.jobs),
            [],
            "\nA nightly-only job is `if: github.event_name == 'schedule' || inputs.nightly`, "
            "and is listed in NIGHTLY_ONLY.",
        )

    def test_the_mutation_gate_is_skipped_with_its_shards(self):
        # Its `always()` would run it over no outcomes.
        for event, nightly, want in [
            ("workflow_dispatch", False, False),
            ("workflow_dispatch", True, True),
            ("schedule", "", True),
            ("push", "", False),
            ("pull_request", "", False),
        ]:
            with self.subTest(event=event, nightly=nightly):
                ran = runs(self.jobs, event, nightly=nightly)
                self.assertEqual({"mutants", "mutants-gate"} & ran, {"mutants", "mutants-gate"} if want else set())

    def test_the_ab_bench_runs_on_a_default_dispatch(self):
        # `bench_ab_base` is an input of its own and needs no `nightly`.
        self.assertIn("bench-ab", runs(self.jobs, "workflow_dispatch", BRANCH, False))

    def test_the_input_is_a_boolean_that_defaults_to_false(self):
        # An untyped input is a string, and the string `false` is true.
        declared = re.search(r"^      nightly:\n((?: {8,}.*\n)+)", self.text, re.M)
        self.assertIsNotNone(declared)
        self.assertRegex(declared[1], r"(?m)^        type: boolean$")
        self.assertRegex(declared[1], r"(?m)^        default: false$")

    def test_this_contract_runs_on_a_pull_request(self):
        jobs = self.text.split("\njobs:\n", 1)[1]
        holder = re.findall(r"^  ([\w-]+):$", jobs[: jobs.index("scripts/test_ci_triggers.py")], re.M)[-1]
        self.assertIn(holder, runs(self.jobs, "pull_request", "refs/pull/1/merge"))


class Catches(unittest.TestCase):
    """The rule, broken in the ways it is likely to be."""

    def setUp(self):
        self.text = WORKFLOW.read_text()

    def assert_breaks(self, text: str, job: str):
        self.assertNotEqual(text, self.text)
        self.assertIn(job, " ".join(broken_rules(parse(text))))

    def test_a_new_nightly_job_that_names_the_dispatch(self):
        for condition in (
            "github.event_name == 'schedule' || github.event_name == 'workflow_dispatch'",
            "github.event_name != 'push' && github.event_name != 'pull_request'",
            "github.event_name == 'schedule'",
        ):
            with self.subTest(condition):
                self.assert_breaks(self.text.rstrip() + f"\n\n  newcomer:\n    if: {condition}\n", "newcomer")

    def test_a_gate_that_ignores_the_input(self):
        self.assert_breaks(re.sub(r"    if: always\(\) && .*", "    if: always()", self.text), "mutants-gate")

    def test_a_condition_it_cannot_read(self):
        with self.assertRaises(ValueError):
            broken_rules(parse(self.text.rstrip() + "\n\n  newcomer:\n    if: github.actor == 'x'\n"))


if __name__ == "__main__":
    unittest.main()
