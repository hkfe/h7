"""The weekly CI report, .github/scripts/ci_stats.py, on made-up runs and
comments (no network)."""

import importlib.util
import json
import unittest
from collections import Counter
from datetime import datetime, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / ".github" / "scripts" / "ci_stats.py"

spec = importlib.util.spec_from_file_location("ci_stats", SCRIPT)
stats = importlib.util.module_from_spec(spec)
spec.loader.exec_module(stats)

SINCE = datetime(2026, 12, 1, tzinfo=timezone.utc)


def job(labels, start, end):
    return {"labels": labels, "started_at": start, "completed_at": end}


class StatsTest(unittest.TestCase):
    def test_minutes_round_up_per_job_by_os_and_workflow(self):
        runs = [{"id": 1, "name": "CI", "conclusion": "success"}, {"id": 2, "name": "Build", "conclusion": "failure"}]
        jobs = {
            1: [
                job(["ubuntu-latest"], "2026-12-02T10:00:00Z", "2026-12-02T10:00:10Z"),
                job(["windows-latest"], "2026-12-02T10:00:00Z", "2026-12-02T10:02:01Z"),
                # Skipped: never started.
                job(["ubuntu-latest"], None, None),
            ],
            2: [job(["macos-15-intel"], "2026-12-02T10:00:00Z", "2026-12-02T10:30:00Z")],
        }
        by_os, by_workflow, conclusions = stats.minutes(runs, lambda r: jobs[r["id"]])
        self.assertEqual(by_os, Counter({"ubuntu": 1, "windows": 3, "macos": 30}))
        self.assertEqual(by_workflow, Counter({"CI": 4, "Build": 30}))
        self.assertEqual(conclusions, Counter({"success": 1, "failure": 1}))

    def test_a_sample_scales_up_to_every_run(self):
        runs = [{"id": i, "name": "CI", "conclusion": "success"} for i in range(10)]
        runs += [{"id": 100, "name": "Bot", "conclusion": "skipped"}]
        picked, factors = stats.sample(runs, 5)
        self.assertEqual(len(picked), 5)
        self.assertEqual(factors, {"CI": 2.0})
        job_ = job(["ubuntu-latest"], "2026-12-02T10:00:00Z", "2026-12-02T10:01:00Z")
        by_os, by_workflow, _ = stats.minutes(picked, lambda r: [job_], factors)
        self.assertEqual(by_os, Counter({"ubuntu": 10}))

    def test_runs_whose_jobs_cannot_be_read_are_left_out(self):
        by_os, _, conclusions = stats.minutes([{"id": 1, "name": "CI", "conclusion": "success"}], lambda r: None)
        self.assertEqual(by_os, Counter())
        self.assertEqual(conclusions, Counter({"success": 1}))

    def test_flaky_counts_read_the_report_entries(self):
        entry = json.dumps({"tests": ["a > b", "c"], "pr": "3", "sha": "x"})
        comments = [
            {"created_at": "2026-12-02T00:00:00Z", "body": f"Flaky in PR #3\n\n<!-- h7-flaky {entry} -->\n"},
            {"created_at": "2026-12-03T00:00:00Z", "body": f"<!-- h7-flaky {json.dumps({'tests': ['c']})} -->"},
            # Too old, and a comment by a person.
            {"created_at": "2026-11-01T00:00:00Z", "body": f"<!-- h7-flaky {entry} -->"},
            {"created_at": "2026-12-04T00:00:00Z", "body": "Fixed c in #9."},
        ]
        self.assertEqual(stats.flaky_counts(comments, SINCE), Counter({"c": 2, "a > b": 1}))

    def test_the_report_has_minutes_and_flaky_tests(self):
        text = stats.report(
            7,
            [{}, {}],
            Counter({"ubuntu": 10, "macos": 30}),
            Counter({"CI": 40}),
            Counter({"success": 2}),
            Counter({"c": 2}),
        )
        self.assertIn("**40 job minutes**", text)
        self.assertIn("| macos | 30 |", text)
        self.assertIn("Flaky: 2 report(s) of 1 test(s)", text)
        self.assertIn("Flaky: none.", stats.report(7, [], Counter(), Counter(), Counter(), Counter()))

    def test_the_report_entry_format_matches_junit_report(self):
        spec2 = importlib.util.spec_from_file_location("junit_report", ROOT / ".github" / "scripts" / "junit_report.py")
        junit = importlib.util.module_from_spec(spec2)
        spec2.loader.exec_module(junit)
        body = junit.issue_entry([{"job": "j", "test": "t"}], "u", "abcdef1", "4")
        comment = {"created_at": "2026-12-05T00:00:00Z", "body": body}
        self.assertEqual(stats.flaky_counts([comment], SINCE), Counter({"t": 1}))


if __name__ == "__main__":
    unittest.main()
