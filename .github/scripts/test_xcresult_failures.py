#!/usr/bin/env python3
"""The contract of `xcresult-failures.py --passed`, as assertions.

`-only-testing` runs nothing for a name that matches no test, and says nothing.
`--passed` is what turns that into a failure, so what it must refuse is pinned
here, on a tree shaped as `xcresulttool` prints one.
"""

from __future__ import annotations

import importlib.util
import unittest
from pathlib import Path

SCRIPT = Path(__file__).with_name("xcresult-failures.py")
SPEC = importlib.util.spec_from_file_location("xcresult_failures", SCRIPT)
assert SPEC and SPEC.loader
SUBJECT = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(SUBJECT)


def report(**cases: str) -> dict:
    """A report of one suite, `Audit`, with these results by test name."""
    suite = {
        "nodeType": "Test Suite",
        "name": "Audit",
        "children": [
            {
                "nodeType": "Test Case",
                "nodeIdentifier": f"Audit/{name}()",
                "result": result,
            }
            for name, result in cases.items()
        ],
    }
    return {"testNodes": [{"nodeType": "Test Plan", "children": [suite]}]}


class Passed(unittest.TestCase):
    def test_every_name_passed(self) -> None:
        ran = report(testBrowse="Passed", testCalendar="Passed")
        names = ["Audit/testBrowse", "Audit/testCalendar"]
        self.assertEqual(SUBJECT.not_passed(ran, names), [])
        self.assertEqual(SUBJECT.not_passed(ran, ["Audit"]), [])

    def test_a_name_that_ran_nothing_is_named(self) -> None:
        ran = report(testBrowsePasses="Passed")
        for name in ["Audit/testBrowse", "Aud"]:
            (wrong,) = SUBJECT.not_passed(ran, [name])
            self.assertIn(f"{name}: did not run", wrong)
        self.assertEqual(len(SUBJECT.not_passed({"testNodes": []}, ["Audit"])), 1)

    def test_a_skipped_or_failed_test_did_not_pass(self) -> None:
        ran = report(testBrowse="Skipped", testCalendar="Failed", testFocus="Passed")
        wrong = ["Audit/testBrowse: Skipped", "Audit/testCalendar: Failed"]
        self.assertEqual(SUBJECT.not_passed(ran, ["Audit"]), wrong)
        self.assertEqual(SUBJECT.not_passed(ran, ["Audit/testBrowse"]), wrong[:1])


if __name__ == "__main__":
    unittest.main()
