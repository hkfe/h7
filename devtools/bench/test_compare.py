"""The alarm decision of compare.py, one table.

Run: python3 -m unittest devtools/bench/test_compare.py (the nightly bench
job runs it before it compares anything).
"""

import os
import sys
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import compare  # noqa: E402


def doc(**measures):
    return {"target": "t", "measures": {k.replace("__", "/"): {"median_ns": v} for k, v in measures.items()}}


class AlarmDecision(unittest.TestCase):
    def test_a_target_alarms_only_on_a_regression_or_a_ceiling(self):
        ceiling = {"a/x": {"ceiling_ns": 150.0, "tolerance": None}}
        loose = {"a/x": {"ceiling_ns": None, "tolerance": 2.0}}
        # (case, result, baseline, alarms, failed, status of a/x)
        cases = [
            ("under the tolerance", doc(a__x=120), doc(a__x=100), {}, False, "OK"),
            ("over the tolerance", doc(a__x=131), doc(a__x=100), {}, True, "REGRESSED"),
            ("over the default, under its own tolerance", doc(a__x=190), doc(a__x=100), loose, False, "OK"),
            ("over its ceiling, no baseline", doc(a__x=151), None, ceiling, True, "CEILING"),
            ("under its ceiling, no baseline", doc(a__x=149), None, ceiling, False, "OK"),
            ("a new id", doc(a__x=100, a__y=5), doc(a__x=100), {}, False, "OK"),
            ("a missing id", doc(a__y=5), doc(a__x=100, a__y=5), {}, False, "MISSING"),
        ]
        for case, result, baseline, alarms, failed, status in cases:
            with self.subTest(case):
                rows, time_fail, got = compare.compare(result, baseline, alarms)
                self.assertEqual(got, failed)
                self.assertEqual({i: s for s, i, _ in rows}["a/x"], status)
                self.assertEqual(time_fail, ["a/x"] if failed else [])


if __name__ == "__main__":
    unittest.main()
