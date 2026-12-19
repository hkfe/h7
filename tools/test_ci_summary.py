"""The failed-test evidence summary, .github/scripts/ci_summary.py."""

import importlib.util
import json
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / ".github" / "scripts" / "ci_summary.py"

spec = importlib.util.spec_from_file_location("ci_summary", SCRIPT)
ci_summary = importlib.util.module_from_spec(spec)
spec.loader.exec_module(ci_summary)


class SummaryTest(unittest.TestCase):
    def setUp(self):
        self._dir = tempfile.TemporaryDirectory()
        self.root = Path(self._dir.name)

    def tearDown(self):
        self._dir.cleanup()

    def folder(self, name):
        path = self.root / "rust" / name
        path.mkdir(parents=True)
        return path

    def test_nothing_failed_says_nothing(self):
        self.assertEqual(ci_summary.summary(self.root), "")
        self.assertEqual(ci_summary.summary(self.root / "missing"), "")

    def test_a_failed_test_shows_its_first_error_log_and_crash(self):
        test = self.folder("lanes_stop-123")
        lines = [f"line {n}" for n in range(50)]
        lines[10] = "client 3: error: the pipe broke"
        (test / "server.log").write_text("\n".join(lines) + "\n")
        (test / "crash-server-1.json").write_text(json.dumps({"message": "boom", "location": "hub.rs:1"}))
        (test / "fake-claude-chat.log").write_text("a\nb\n")
        text = ci_summary.summary(self.root)
        self.assertIn("Evidence of 1 failed test(s)", text)
        self.assertIn("#### `lanes_stop-123`", text)
        self.assertIn("First error: `client 3: error: the pipe broke`", text)
        self.assertIn("crash crash-server-1.json: boom hub.rs:1", text)
        self.assertIn("line 49", text)
        self.assertNotIn("line 19\n", text)
        self.assertIn("fake-claude-chat.log", text)

    def test_backticks_in_a_log_do_not_break_the_block(self):
        test = self.folder("t-1")
        (test / "server.log").write_text("```\nerror `x`\n")
        text = ci_summary.summary(self.root)
        self.assertNotIn("\n```\n```", text)
        self.assertIn("'''", text)

    def test_the_output_is_capped(self):
        for n in range(200):
            test = self.folder(f"t{n:03}-1")
            (test / "server.log").write_text(("error " + "x" * 290 + "\n") * 40)
        text = ci_summary.summary(self.root)
        self.assertLessEqual(len(text.encode("utf-8")), ci_summary.MAX_BYTES)
        self.assertIn("more (see the artifact)", text)

    def test_the_last_trace_records_are_shown(self):
        test = self.folder("t-1")
        records = [{"ts_us": n, "kind": "wire_in", "conn": 3, "body": {"type": f"req.{n}"}} for n in range(30)]
        records.append({"ts_us": 99, "kind": "life", "conn": 3, "body": {"event": "disconnected"}})
        (test / "trace-server-1.jsonl").write_text("\n".join(json.dumps(r) for r in records) + "\nnot json\n")
        text = ci_summary.summary(self.root)
        self.assertIn("trace-server-1.jsonl", text)
        self.assertIn("disconnected", text)
        self.assertIn("req.29", text)
        self.assertIn("req.12\n", text)
        self.assertNotIn("req.11\n", text)
        self.assertIn("c3", text)

    def test_a_bad_crash_record_is_said(self):
        test = self.folder("t-1")
        (test / "crash-x.json").write_text("not json")
        self.assertIn("crash-x.json: unreadable", ci_summary.summary(self.root))

    def test_usage(self):
        self.assertEqual(ci_summary.main([]), 2)


if __name__ == "__main__":
    unittest.main()
