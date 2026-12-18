"""Flaky-test reports, .github/scripts/junit_report.py, on JUnit files in
the shapes cargo-nextest and bun write, and a fake GitHub (no network)."""

import importlib.util
import json
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / ".github" / "scripts" / "junit_report.py"

spec = importlib.util.spec_from_file_location("junit_report", SCRIPT)
report = importlib.util.module_from_spec(spec)
spec.loader.exec_module(report)

# cargo-nextest with retries: a pass on retry is a testcase with
# <flakyFailure>; failing every attempt is <failure> plus <rerunFailure>.
NEXTEST = """<?xml version="1.0" encoding="UTF-8"?>
<testsuites name="nextest-run" tests="4" failures="1" errors="0" uuid="x" timestamp="t" time="3.2">
  <testsuite name="h7-server::server" tests="3" disabled="0" errors="0" failures="1">
    <testcase name="opens_a_chat" classname="h7-server::server" timestamp="t" time="0.5"/>
    <testcase name="reconnects" classname="h7-server::server" timestamp="t" time="1.5">
      <flakyFailure timestamp="t" time="1.0" message="code 101" type="test failure">thread panicked</flakyFailure>
    </testcase>
    <testcase name="broken" classname="h7-server::server" timestamp="t" time="0.2">
      <failure message="code 101" type="test failure">panicked</failure>
      <rerunFailure timestamp="t" time="0.2" type="test failure">panicked</rerunFailure>
    </testcase>
  </testsuite>
  <testsuite name="h7-core" tests="1" disabled="0" errors="0" failures="0">
    <testcase name="rules::tests::allows" classname="h7-core" timestamp="t" time="0.01"/>
  </testsuite>
</testsuites>
"""

BUN_FIRST = """<?xml version="1.0" encoding="UTF-8"?>
<testsuites name="bun test" tests="4" assertions="4" failures="2" skipped="1" time="1.0">
  <testsuite name="test/connection.test.ts" file="test/connection.test.ts" tests="2" failures="1">
    <testsuite name="connection" file="test/connection.test.ts" line="5" tests="2" failures="1">
      <testcase name="reconnects" classname="connection" time="0.1" file="test/connection.test.ts" line="6">
        <failure type="AssertionError" />
      </testcase>
      <testcase name="connects" classname="connection" time="0.1" file="test/connection.test.ts" line="9" />
    </testsuite>
  </testsuite>
  <testsuite name="test/menu.test.ts" file="test/menu.test.ts" tests="2" failures="1" skipped="1">
    <testcase name="opens" classname="" time="0.1" file="test/menu.test.ts" line="3">
      <failure type="AssertionError" />
    </testcase>
    <testcase name="later" classname="" time="0" file="test/menu.test.ts" line="8">
      <skipped />
    </testcase>
  </testsuite>
</testsuites>
"""

BUN_RETRY = """<?xml version="1.0" encoding="UTF-8"?>
<testsuites name="bun test" tests="3" failures="1">
  <testsuite name="test/connection.test.ts" file="test/connection.test.ts">
    <testsuite name="connection" file="test/connection.test.ts">
      <testcase name="reconnects" classname="connection" file="test/connection.test.ts" />
      <testcase name="connects" classname="connection" file="test/connection.test.ts" />
    </testsuite>
  </testsuite>
  <testsuite name="test/menu.test.ts" file="test/menu.test.ts">
    <testcase name="opens" classname="" file="test/menu.test.ts"><failure /></testcase>
  </testsuite>
</testsuites>
"""


class JunitTest(unittest.TestCase):
    def setUp(self):
        self.dir = Path(tempfile.mkdtemp())

    def tearDown(self):
        import shutil

        shutil.rmtree(self.dir)

    def write(self, name, text):
        path = self.dir / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
        return str(path)

    def test_nextest_flaky_is_a_pass_on_retry_only(self):
        entries = report.nextest_flaky([self.write("n.xml", NEXTEST)], "rust (ubuntu-latest) integration")
        self.assertEqual(
            entries, [{"job": "rust (ubuntu-latest) integration", "test": "h7-server::server > reconnects"}]
        )

    def test_counts(self):
        self.assertEqual(report.counts([self.write("n.xml", NEXTEST)]), {"passed": 3, "failed": 1, "skipped": 0})
        self.assertEqual(report.counts([self.write("b.xml", BUN_FIRST)]), {"passed": 1, "failed": 2, "skipped": 1})

    def test_bun_failed_files(self):
        self.assertEqual(
            report.failed_files(self.write("b.xml", BUN_FIRST)), ["./test/connection.test.ts", "./test/menu.test.ts"]
        )

    def test_bun_flaky_failed_then_passed(self):
        entries = report.bun_flaky(self.write("1.xml", BUN_FIRST), self.write("2.xml", BUN_RETRY), "tui (windows-latest)")
        self.assertEqual(entries, [{"job": "tui (windows-latest)", "test": "test/connection.test.ts > connection > reconnects"}])

    def test_timing_lists_the_slowest(self):
        text = report.timing([self.write("n.xml", NEXTEST)], "rust unit", top=2)
        self.assertIn("### rust unit", text)
        self.assertIn("4 tests, 2.2 s of test time: 2 passed, 1 flaky, 1 failed, 0 skipped.", text)
        self.assertLess(text.index("reconnects"), text.index("opens_a_chat"))
        self.assertNotIn("allows", text)

    def test_collect_dedupes_across_artifacts(self):
        entry = [{"job": "j", "test": "t"}]
        self.write("junit-a/flaky-unit.json", json.dumps(entry))
        self.write("junit-b/flaky.json", json.dumps(entry + [{"job": "k", "test": "a"}]))
        self.write("junit-c/flaky.json", "")
        self.assertEqual(report.collect(self.dir), [{"job": "k", "test": "a"}, {"job": "j", "test": "t"}])


class FakeGitHub:
    def __init__(self, comments=(), issues=()):
        self.comments = list(comments)
        self.issues = list(issues)
        self.calls = []

    def __call__(self, args, payload=None):
        self.calls.append((args, payload))
        path = args[-1]
        if "--slurp" in args:
            return [self.comments]
        if path.startswith("repos/o/r/issues?labels="):
            return self.issues
        if args[:2] == ["-X", "POST"] and path == "repos/o/r/issues":
            return {"number": 99}
        return {}


ENTRIES = [{"job": "rust (ubuntu-latest) unit", "test": "h7-core > rules::tests::allows"}]


class PostTest(unittest.TestCase):
    def test_flaky_on_a_pr_comments_and_opens_the_issue(self):
        api = FakeGitHub()
        done = report.post(ENTRIES, "o/r", "https://run", "abcdef1234", "12", api=api)
        self.assertEqual(done, ["commented on the PR", "added to issue #99"])
        posts = [(a[-1], p) for a, p in api.calls if a[:2] == ["-X", "POST"]]
        self.assertEqual(posts[0][0], "repos/o/r/issues/12/comments")
        self.assertIn("Flaky: 1 test(s)", posts[0][1]["body"])
        self.assertIn(report.MARKER, posts[0][1]["body"])
        self.assertEqual(posts[1][1]["labels"], ["flaky"])
        self.assertEqual(posts[2][0], "repos/o/r/issues/99/comments")
        self.assertIn('"tests": ["h7-core > rules::tests::allows"]', posts[2][1]["body"])

    def test_the_sticky_comment_is_updated_in_place(self):
        api = FakeGitHub(comments=[{"id": 5, "body": report.MARKER + "\nold"}], issues=[{"number": 7}])
        done = report.post(ENTRIES, "o/r", "https://run", "abcdef1234", "12", api=api)
        self.assertEqual(done, ["updated the PR comment", "added to issue #7"])
        self.assertEqual(api.calls[1][0], ["-X", "PATCH", "repos/o/r/issues/comments/5"])

    def test_clean_run_clears_an_old_comment_and_posts_nothing_new(self):
        api = FakeGitHub(comments=[{"id": 5, "body": report.MARKER}])
        self.assertEqual(report.post([], "o/r", "u", "abcdef1234", "12", api=api), ["updated the PR comment"])
        self.assertIn("none", api.calls[1][1]["body"])
        api = FakeGitHub()
        self.assertEqual(report.post([], "o/r", "u", "abcdef1234", "12", api=api), [])

    def test_a_push_goes_to_the_issue_only(self):
        api = FakeGitHub(issues=[{"number": 7}])
        self.assertEqual(report.post(ENTRIES, "o/r", "u", "abcdef1234", "", api=api), ["added to issue #7"])


if __name__ == "__main__":
    unittest.main()
