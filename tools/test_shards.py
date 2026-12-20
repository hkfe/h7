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
