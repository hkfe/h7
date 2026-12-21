"""The test shards, .github/scripts/shards.py (no cargo, no network)."""

import contextlib
import importlib.util
import io
import json
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / ".github" / "scripts" / "shards.py"

spec = importlib.util.spec_from_file_location("shards", SCRIPT)
shards = importlib.util.module_from_spec(spec)
spec.loader.exec_module(shards)


class PlanTest(unittest.TestCase):
    def test_every_binary_is_in_exactly_one_shard(self):
        ids = [f"crate::t{i}" for i in range(40)]
        timings = {i: float(n % 7) for n, i in enumerate(ids[:30])}
        for count in (1, 2, 3, 5):
            plan = shards.plan(ids, timings, count)
            seen = [b for s in plan["shards"] for b in s["binaries"]]
            self.assertEqual(sorted(seen), sorted(ids), count)
            self.assertEqual(len(plan["shards"]), count)

    def test_the_shards_are_even(self):
        timings = {"a": 30.0, "b": 20.0, "c": 20.0, "d": 10.0, "e": 10.0, "f": 10.0}
        plan = shards.plan(sorted(timings), timings, 2)
        self.assertEqual([s["seconds"] for s in plan["shards"]], [50.0, 50.0])

    def test_it_is_deterministic(self):
        timings = {f"x{i}": 1.0 for i in range(10)}
        ids = sorted(timings)
        self.assertEqual(shards.plan(ids, timings, 3), shards.plan(list(reversed(ids)), timings, 3))

    def test_an_unmeasured_binary_weighs_the_median(self):
        plan = shards.plan(["a", "b", "c", "new"], {"a": 1.0, "b": 2.0, "c": 9.0}, 2)
        self.assertEqual(plan["unmeasured"], ["new"])
        self.assertEqual(sum(s["seconds"] for s in plan["shards"]), 14.0)

    def test_timings_of_binaries_that_are_gone_are_ignored(self):
        plan = shards.plan(["a"], {"a": 1.0, "gone": 100.0}, 2)
        self.assertEqual([s["binaries"] for s in plan["shards"]], [["a"], []])

    def test_no_timings_falls_back_to_hash(self):
        plan = shards.plan(["a", "b"], {}, 3)
        self.assertEqual(plan["source"], "hash")
        self.assertEqual(shards.args(plan, 2), ["--partition", "hash:2/3", "--no-tests=pass"])

    def test_the_committed_timings_cover_every_runner(self):
        data = json.loads((ROOT / ".config" / "test-timings.json").read_text(encoding="utf-8"))
        changes_spec = importlib.util.spec_from_file_location("changes", ROOT / ".github" / "scripts" / "changes.py")
        changes = importlib.util.module_from_spec(changes_spec)
        changes_spec.loader.exec_module(changes)
        for os_name, _ in changes.PLATFORMS:
            self.assertTrue(data.get(os_name), os_name)


class TestCountsTest(unittest.TestCase):
    LISTING = {"rust-suites": {
        "a": {"testcases": {"t1": {"filter-match": {"status": "matches"}}, "t2": {"filter-match": {"status": "matches"}}}},
        "b": {"testcases": {"t": {"filter-match": {"status": "mismatch", "reason": "ignored"}}}},
        "new": {"testcases": {"t1": {"filter-match": {"status": "matches"}}, "t2": {"filter-match": {"status": "matches"}}, "t3": {"filter-match": {"status": "matches"}}, "t4": {"filter-match": {"status": "matches"}}}},
    }}

    def test_counts(self):
        self.assertEqual(shards.test_counts(self.LISTING), {"a": 2, "b": 0, "new": 4})
        self.assertEqual(shards.test_counts({"rust-suites": {"a": {}}}), {})

    def test_a_binary_with_no_tests_now_is_not_tested(self):
        # `b` had tests when timed, has none now: its shard may run nothing.
        plan = shards.plan(["a", "b"], {"a": 1.0, "b": 50.0}, 2, {"a": 2, "b": 0})
        by_binary = {b: s for s in plan["shards"] for b in s["binaries"]}
        self.assertFalse(by_binary["b"]["tested"])
        self.assertTrue(by_binary["a"]["tested"])
        self.assertEqual(shards.args(plan, plan["shards"].index(by_binary["b"]) + 1)[-1], "--no-tests=pass")

    def test_an_unmeasured_binary_weighs_its_tests(self):
        # 2 tests took 4 s: 2 s a test, so 4 new tests weigh 8 s.
        plan = shards.plan(["a", "new"], {"a": 4.0}, 1, shards.test_counts(self.LISTING))
        self.assertEqual(plan["shards"][0]["seconds"], 12.0)


class PerTestTest(unittest.TestCase):
    def test_a_binary_with_no_tests_left_does_not_skew_the_mean(self):
        # a: 2 tests in 4 s; gone: 100 s, no tests now; new: 3 tests -> 6 s.
        plan = shards.plan(["a", "gone", "new"], {"a": 4.0, "gone": 100.0}, 1, {"a": 2, "gone": 0, "new": 3})
        self.assertEqual(plan["shards"][0]["seconds"], 10.0)


class ArgsTest(unittest.TestCase):
    def test_a_filterset_of_the_shards_binaries(self):
        plan = shards.plan(["h7-server::bin/h7-server", "h7-lua", "h7-server::lanes"], {"h7-lua": 1, "h7-server::lanes": 5, "h7-server::bin/h7-server": 3}, 2)
        self.assertEqual(shards.args(plan, 1), ["-E", "binary_id(=h7-server::lanes)", "--no-tests=fail"])
        self.assertEqual(shards.args(plan, 2), ["-E", "binary_id(=h7-lua) | binary_id(=h7-server::bin/h7-server)", "--no-tests=fail"])

    def test_a_shard_of_unmeasured_binaries_may_run_no_tests(self):
        plan = shards.plan(["a", "new"], {"a": 5.0}, 2)
        self.assertEqual(shards.args(plan, 2), ["-E", "binary_id(=new)", "--no-tests=pass"])

    def test_an_empty_shard_runs_nothing(self):
        plan = shards.plan(["a"], {"a": 1.0}, 3)
        self.assertEqual(shards.args(plan, 3), ["-E", "none()", "--no-tests=pass"])

    def test_a_shard_out_of_range_fails(self):
        plan = shards.plan(["a"], {"a": 1.0}, 2)
        with self.assertRaises(ValueError):
            shards.args(plan, 3)
        with self.assertRaises(ValueError):
            shards.args(plan, 0)

    def test_an_odd_binary_id_fails(self):
        plan = shards.plan(["a)b"], {"a)b": 1.0}, 1)
        with self.assertRaises(ValueError):
            shards.args(plan, 1)


JUNIT = """<?xml version="1.0" encoding="UTF-8"?>
<testsuites name="nextest-run" tests="3">
  <testsuite name="h7-server::lanes" tests="2">
    <testcase name="a" classname="h7-server::lanes" time="1.25"/>
    <testcase name="b" classname="h7-server::lanes" time="2.5"/>
  </testsuite>
  <testsuite name="h7-lua" tests="1">
    <testcase name="c" classname="h7-lua" time="0.04"/>
  </testsuite>
</testsuites>
"""


class MainTest(unittest.TestCase):
    def test_timings_then_plan_then_args(self):
        with tempfile.TemporaryDirectory() as d:
            d = Path(d)
            (d / "junit.xml").write_text(JUNIT, encoding="utf-8")
            timings = d / "timings.json"
            out = io.StringIO()
            with contextlib.redirect_stdout(out):
                self.assertEqual(shards.main(["timings", "--os", "ubuntu-latest", "--into", str(timings), str(d / "junit.xml")]), 0)
            self.assertEqual(json.loads(timings.read_text(encoding="utf-8")), {"ubuntu-latest": {"h7-lua": 0.0, "h7-server::lanes": 3.8}})
            listing = {"rust-build-meta": {}, "test-count": 0, "rust-suites": {"h7-lua": {}, "h7-server::lanes": {}, "h7-server::new": {}}}
            (d / "list.json").write_text(json.dumps(listing), encoding="utf-8")
            with contextlib.redirect_stdout(out):
                code = shards.main(["plan", "--binaries", str(d / "list.json"), "--timings", str(timings), "--os", "ubuntu-latest", "--count", "2", "--out", str(d / "plan.json")])
            self.assertEqual(code, 0)
            self.assertIn("h7-server::new", out.getvalue())
            first = io.StringIO()
            with contextlib.redirect_stdout(first):
                shards.main(["args", "--plan", str(d / "plan.json"), "--shard", "1"])
            self.assertEqual(first.getvalue().splitlines(), ["-E", "binary_id(=h7-server::lanes)", "--no-tests=fail"])
            # Another runner with no timings: hash partition.
            with contextlib.redirect_stdout(out):
                shards.main(["plan", "--binaries", str(d / "list.json"), "--timings", str(timings), "--os", "windows-latest", "--count", "2", "--out", str(d / "plan.json")])
            second = io.StringIO()
            with contextlib.redirect_stdout(second):
                shards.main(["args", "--plan", str(d / "plan.json"), "--shard", "2"])
            self.assertEqual(second.getvalue().splitlines(), ["--partition", "hash:2/2", "--no-tests=pass"])


if __name__ == "__main__":
    unittest.main()
