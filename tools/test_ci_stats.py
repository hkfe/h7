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


JUNIT = """<?xml version="1.0" encoding="UTF-8"?>
<testsuites name="nextest-run">
  <testsuite name="h7-server::lanes"><testcase name="a" time="2.0"/></testsuite>
</testsuites>
"""


def zipped(files):
    import io
    import zipfile

    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w") as z:
        for name, text in files.items():
            z.writestr(name, text)
    return buf.getvalue()


class TimingsTest(unittest.TestCase):
    def test_drift_is_a_more_even_split(self):
        counts = {"u": 2}
        old = {"u": {"a": 10.0, "b": 10.0, "c": 10.0, "d": 10.0}}
        # Noise that leaves the split as it is: not worth a commit.
        self.assertFalse(stats.drifted(old, {"u": {"a": 11.0, "b": 9.0, "c": 10.5, "d": 9.5}}, counts))
        # a and b got slow: the old plan put them together (45 s against 5 s).
        new = {"u": {"a": 20.0, "b": 25.0, "c": 2.0, "d": 3.0}}
        self.assertTrue(stats.drifted(old, new, counts))
        # A runner with no old timings at all.
        self.assertTrue(stats.drifted({}, new, counts))

    def test_which_artifacts_hold_timings(self):
        artifacts = [
            {"name": "junit-rust-windows-latest-1", "id": 1},
            {"name": "junit-rust-windows-latest-2", "id": 2},
            {"name": "junit-rust-windows-latest-testkit", "id": 3},
            {"name": "junit-rust-macos-latest", "id": 4},
            {"name": "junit-tui-ubuntu-latest", "id": 5},
            {"name": "junit-rust-ubuntu-latest-1", "id": 6, "expired": True},
        ]
        found = {os: [a["id"] for a in group] for os, group in stats.timing_artifacts(artifacts).items()}
        self.assertEqual(found, {"windows-latest": [1, 2], "macos-latest": [4]})

    def test_a_rerun_artifact_counts_once(self):
        artifacts = [
            {"name": "junit-rust-windows-latest-2", "id": 10},
            {"name": "junit-rust-windows-latest-1", "id": 11},
            {"name": "junit-rust-windows-latest-2", "id": 20},
        ]
        found = {os: [a["id"] for a in group] for os, group in stats.timing_artifacts(artifacts).items()}
        self.assertEqual(found, {"windows-latest": [11, 20]})

    def test_refresh_writes_each_runner(self):
        import contextlib
        import io
        import tempfile

        def api(args):
            if "runs?" in args[-1]:
                return {"workflow_runs": [{"id": 7}]}
            return [{"artifacts": [{"name": "junit-rust-ubuntu-latest-1", "id": 11}, {"name": "junit-rust-ubuntu-latest-testkit", "id": 12}]}]

        def download(args):
            self.assertIn("artifacts/11/zip", args[0])
            return zipped({"rust-shard-1.xml": JUNIT, "rust-testkit.xml": JUNIT, "flaky-rust-1.json": "[]"})

        with tempfile.TemporaryDirectory() as d:
            path = Path(d) / "timings.json"
            path.write_text(json.dumps({"windows-latest": {"x": 1.0}}), encoding="utf-8")
            with contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(stats.refresh_timings("o/r", path, api=api, download=download), 7)
            data = json.loads(path.read_text(encoding="utf-8"))
        self.assertEqual(data, {"ubuntu-latest": {"h7-server::lanes": 2.0}, "windows-latest": {"x": 1.0}})


if __name__ == "__main__":
    unittest.main()
