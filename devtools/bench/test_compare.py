"""Tests for devtools/bench/compare.py, devtools/bench/collect.py and devtools/bench/run.sh.

Run from the repo root: python3 -m unittest devtools/bench/test_compare.py
"""

import json
import os
import re
import shutil
import stat
import subprocess
import sys
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)

import collect  # noqa: E402
import compare  # noqa: E402

ALARMS = os.path.join(HERE, "alarms.toml")


def dump(obj, path):
    with open(path, "w", encoding="utf-8") as f:
        json.dump(obj, f)


def load(path):
    with open(path, encoding="utf-8") as f:
        return json.load(f)


def open_text(path):
    with open(path, encoding="utf-8") as f:
        return f.read()


def doc(measures, crate="h7-fake"):
    return {
        "crate": crate,
        "sha": "abc1234",
        "box": "Linux 4c test",
        "runs": 3,
        "measures": {k: {"median_ns": v, "runs_ns": [v, v, v]} for k, v in measures.items()},
    }


class Tmp(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.mkdtemp(prefix="bench-test-")
        self.addCleanup(shutil.rmtree, self.tmp, True)

    def path(self, *parts):
        return os.path.join(self.tmp, *parts)

    def write_json(self, name, data):
        p = self.path(name)
        with open(p, "w", encoding="utf-8") as f:
            json.dump(data, f)
        return p

    def write_text(self, name, text):
        p = self.path(name)
        with open(p, "w", encoding="utf-8") as f:
            f.write(text)
        return p

    def run_compare(self, result, baseline, alarms_text="", previous=None):
        r = self.write_json("result.json", result)
        b = self.write_json("baseline.json", baseline) if baseline is not None else self.path("none.json")
        a = self.write_text("alarms.toml", alarms_text)
        failing = self.path("failing.txt")
        argv = [sys.executable, os.path.join(HERE, "compare.py"), r, b, "--alarms", a, "--failing-out", failing]
        if previous is not None:
            # "missing" stands for a night with no previous result file.
            argv += ["--previous", self.path("none-prev.json") if previous == "missing"
                     else self.write_json("previous.json", previous)]
        out = subprocess.run(argv, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, universal_newlines=True)
        with open(failing, encoding="utf-8") as f:
            ids = f.read().split()
        return out.returncode, out.stdout, ids


ENC = "wire.codec/encode/64"
DEC = "wire.codec/decode/64"
RTT = "kernel.runtime/actor_rtt"
BASE = {ENC: 1000.0, DEC: 2000.0}
TOL_150 = '"wire.codec/encode/64" = { tolerance = 1.50 }\n'
BOTH = '"a/b" = { ceiling_ns = 500, tolerance = 2.0 }  # both\n'

# (case, result, baseline (None: no file), alarms, exit code, ids to re-run,
#  (status, id) that must lead a line of the output, or None)
VERDICTS = [
    ("identical passes", BASE, BASE, "", 0, [], None),
    ("faster passes", {ENC: 500.0, DEC: 1000.0}, BASE, "", 0, [], None),
    ("21 percent slower fails", dict(BASE, **{ENC: 1210.0}), BASE, "", 1, [ENC], ("REGRESSED", ENC)),
    ("19 percent slower passes", dict(BASE, **{ENC: 1190.0}), BASE, "", 0, [], None),
    ("exactly 1.20x passes", dict(BASE, **{ENC: 1200.0}), BASE, "", 0, [], None),
    ("over a ceiling fails without a regression", {RTT: 21000.0}, {RTT: 21000.0}, '"%s" = 20_000\n' % RTT,
     1, [RTT], ("CEILING", RTT)),
    ("under a ceiling passes", {RTT: 19000.0}, {RTT: 19000.0}, '"%s" = 20_000\n' % RTT, 0, [], None),
    ("ceiling checked with no baseline", {"s/w": 60e6}, None, '"s/w" = 50_000_000\n', 1, ["s/w"],
     ("CEILING", "s/w")),
    ("no baseline and no ceiling passes", BASE, None, "", 0, [], None),
    ("missing id fails and is not re-run", {ENC: 1000.0}, BASE, "", 1, [], ("MISSING", DEC)),
    ("new id only warns", dict(BASE, **{"wire.codec/encode/4096": 9e9}), BASE, "", 0, [],
     ("NEW", "wire.codec/encode/4096")),
    ("tolerance override lets 1.40x pass", dict(BASE, **{ENC: 1400.0}), BASE, TOL_150, 0, [], None),
    ("tolerance override still fails 1.51x", dict(BASE, **{ENC: 1510.0}), BASE, TOL_150, 1, [ENC], ("REGRESSED", ENC)),
    ("tolerance override is per id", dict(BASE, **{DEC: 2500.0}), BASE, TOL_150, 1, [DEC], ("REGRESSED", DEC)),
    ("inline table ceiling fails", {"a/b": 600.0}, {"a/b": 400.0}, BOTH, 1, ["a/b"], ("CEILING", "a/b")),
    ("inline table tolerance passes", {"a/b": 450.0}, {"a/b": 300.0}, BOTH, 0, [], None),
    ("regression and ceiling both reported", {"a/b": 900.0}, {"a/b": 400.0}, '"a/b" = 500\n', 1, ["a/b"],
     ("REGRESSED+CEILING", "a/b")),
    ("zero baseline does not crash", {"a/b": 1.0}, {"a/b": 0.0}, "", 1, ["a/b"], ("REGRESSED", "a/b")),
]

SLOW = dict(BASE, **{ENC: 1500.0})

# The nightly passes --previous: a ratio regression fails only on its second
# night in a row; a ceiling fails at once.
# (case, previous night ("missing": no file), result, alarms, exit code, (status, id))
REPEATS = [
    ("first night over the limit only warns", BASE, SLOW, "", 0, ("REGRESSED-ONCE", ENC)),
    ("no previous night only warns", "missing", SLOW, "", 0, ("REGRESSED-ONCE", ENC)),
    ("second night in a row fails", SLOW, SLOW, "", 1, ("REGRESSED", ENC)),
    ("previous night slow on another id only warns", dict(BASE, **{DEC: 9000.0}), SLOW, "", 0, ("REGRESSED-ONCE", ENC)),
    ("ceiling fails on the first night", "missing", {RTT: 21000.0}, '"%s" = 20_000\n' % RTT, 1, ("CEILING", RTT)),
]


class CompareTests(Tmp):
    def test_verdicts(self):
        for case, res, base, alarms, code, ids, status in VERDICTS:
            with self.subTest(case):
                got, out, failing = self.run_compare(doc(res), None if base is None else doc(base), alarms)
                self.assertEqual(got, code, out)
                self.assertEqual(failing, ids, out)
                self.assertIn("FAIL" if code else "PASS", out)
                if status:
                    self.assertRegex(out, r"(?m)^%s\s+%s\s" % tuple(map(re.escape, status)))
                if base is None:
                    self.assertIn("checking ceilings only", out)

    def test_a_ratio_regression_alarms_only_on_two_nights_in_a_row(self):
        base = {ENC: 1000.0, DEC: 2000.0, RTT: 21000.0}
        for case, prev, res, alarms, code, status in REPEATS:
            with self.subTest(case):
                previous = prev if prev == "missing" else doc(prev)
                got, out, _ = self.run_compare(doc(res), doc(base if RTT in res else BASE), alarms, previous)
                self.assertEqual(got, code, out)
                self.assertRegex(out, r"(?m)^%s\s+%s\s" % tuple(map(re.escape, status)))

    def test_bad_alarm_value_is_an_error(self):
        with self.assertRaises(ValueError):
            compare.load_alarms(self.write_text("bad.toml", '"a/b" = { ceiling = 5 }\n'))
        with self.assertRaises(ValueError):
            compare.load_alarms(self.write_text("bad2.toml", '"a/b" = { tolerance = 0.5 }\n'))


class AlarmsFileTests(Tmp):
    EXPECTED = {
        "kernel.runtime/send_accepted_p50/50": 1_000_000.0,
        "kernel.runtime/send_accepted_p50/1": 5_000_000.0,
        "kernel.runtime/actor_rtt": 20_000.0,
        "store.log/wake_cold/2000": 50_000_000.0,
    }

    def test_shipped_ceilings(self):
        alarms = compare.load_alarms(ALARMS)
        self.assertEqual({k: v["ceiling_ns"] for k, v in alarms.items()}, self.EXPECTED)

    def test_fallback_parser_matches_tomllib(self):
        text = open_text(ALARMS) + '"x/y" = { tolerance = 1.5, ceiling_ns = 1e3 }  # c\n'
        sub = compare._parse_toml_subset(text)
        self.assertEqual(sub["kernel.runtime/actor_rtt"], 20000)
        self.assertEqual(sub["x/y"], {"tolerance": 1.5, "ceiling_ns": 1000.0})
        try:
            import tomllib
        except ImportError:
            self.skipTest("tomllib needs Python 3.11")
        self.assertEqual(sub, tomllib.loads(text))

    def test_fallback_parser_rejects_garbage(self):
        with self.assertRaises(ValueError):
            compare._parse_toml_subset('"a/b" = "text"\n')


class CollectTests(Tmp):
    def fake_tree(self, root, values, extra_old=True):
        for n, (bid, v) in enumerate(values.items()):
            d = os.path.join(root, "group%d" % n, "case", "new")
            os.makedirs(d)
            dump({"full_id": bid, "group_id": "g"}, os.path.join(d, "benchmark.json"))
            dump({"median": {"point_estimate": v}, "mean": {"point_estimate": v * 9}},
                 os.path.join(d, "estimates.json"))
            if extra_old:
                # criterion keeps the previous run in base/; it must be ignored.
                b = os.path.join(root, "group%d" % n, "case", "base")
                os.makedirs(b)
                dump({"full_id": bid}, os.path.join(b, "benchmark.json"))
                dump({"median": {"point_estimate": 1.0}}, os.path.join(b, "estimates.json"))
        # criterion's report/ dir holds no benchmark.json.
        os.makedirs(os.path.join(root, "report"), exist_ok=True)

    def test_snapshot_reads_new_medians_by_full_id(self):
        crit = self.path("target", "criterion")
        self.fake_tree(crit, {"wire.codec/encode/64": 812.4, "wire.codec/encode/4096": 9000.0})
        self.assertEqual(collect.snapshot(crit), {"wire.codec/encode/64": 812.4, "wire.codec/encode/4096": 9000.0})

    def test_snapshot_cli_and_assemble_median(self):
        snaps = []
        for n, v in enumerate([830.9, 801.0, 812.4]):
            crit = self.path("crit%d" % n)
            self.fake_tree(crit, {"wire.codec/encode/64": v}, extra_old=False)
            out = self.path("snap%d.json" % n)
            subprocess.check_call([sys.executable, os.path.join(HERE, "collect.py"), "snapshot", crit, out])
            snaps.append(out)
        res = self.path("results", "h7-wire.json")
        out = subprocess.check_output(
            [sys.executable, os.path.join(HERE, "collect.py"), "assemble", "--crate", "h7-wire", "--sha", "abc",
             "--box", "Linux 4c x", "--out", res] + snaps, universal_newlines=True)
        self.assertTrue(out.startswith("=== RESULT h7-wire\n"), out)
        self.assertTrue(out.rstrip().endswith("=== END"), out)
        printed = json.loads(out.split("\n", 1)[1].rsplit("=== END", 1)[0])
        written = load(res)
        self.assertEqual(printed, written)
        self.assertEqual(written["crate"], "h7-wire")
        self.assertEqual(written["sha"], "abc")
        self.assertEqual(written["box"], "Linux 4c x")
        self.assertEqual(written["runs"], 3)
        m = written["measures"]["wire.codec/encode/64"]
        self.assertEqual(m["median_ns"], 812.4)
        self.assertEqual(m["runs_ns"], [830.9, 801.0, 812.4])

    def test_empty_tree_is_an_error(self):
        os.makedirs(self.path("empty"))
        r = subprocess.run([sys.executable, os.path.join(HERE, "collect.py"), "snapshot", self.path("empty"),
                            self.path("o.json")], stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        self.assertNotEqual(r.returncode, 0)

    def test_duplicate_id_is_an_error(self):
        crit = self.path("dup")
        self.fake_tree(os.path.join(crit, "a"), {"x/y": 1.0}, extra_old=False)
        self.fake_tree(os.path.join(crit, "b"), {"x/y": 2.0}, extra_old=False)
        with self.assertRaises(SystemExit):
            collect.snapshot(crit)

    def test_filter_matches_exactly_the_ids(self):
        ids = ["wire.codec/encode/64", "kernel.runtime/send_accepted_p50/1", "a-b/c d (x)"]
        rx = re.compile(collect.id_filter(ids))
        for i in ids:
            self.assertTrue(rx.search(i), i)
        for other in ["wire.codec/encode/640", "wireXcodec/encode/64", "kernel.runtime/send_accepted_p50/10",
                      "xwire.codec/encode/64"]:
            self.assertFalse(rx.search(other), other)
        self.assertNotIn("\\ ", collect.id_filter(["a b"]))

    def test_rerun_replaces_known_ids_and_ignores_new_ones(self):
        res = self.path("res.json")
        with open(res, "w") as f:
            json.dump(doc({"hot/a": 150.0}, "c"), f)
        snap = self.path("snap.json")
        with open(snap, "w") as f:
            json.dump({"hot/a": 105.0, "hot/new": 1.0}, f)
        subprocess.check_output([sys.executable, os.path.join(HERE, "collect.py"), "rerun", res, snap])
        m = load(res)["measures"]
        self.assertEqual(sorted(m), ["hot/a"])
        self.assertEqual(m["hot/a"]["median_ns"], 105.0)
        self.assertEqual(m["hot/a"]["rerun_ns"], 105.0)


@unittest.skipIf(shutil.which("bash") is None or os.name == "nt", "run.sh needs bash on Linux")
class RunShTests(Tmp):
    def setUp(self):
        super().setUp()
        os.makedirs(self.path("devtools", "bench", "baselines"))
        for f in ("run.sh", "collect.py", "compare.py", "alarms.toml"):
            shutil.copy(os.path.join(HERE, f), self.path("devtools", "bench", f))
        self.cargo = self.path("fake_cargo.py")
        shutil.copy(os.path.join(HERE, "testdata", "fake_cargo.py"), self.cargo)
        os.chmod(self.cargo, os.stat(self.cargo).st_mode | stat.S_IEXEC)

    def run_sh(self, values, *args, env=None):
        extra = env or {}
        env = dict(os.environ, CARGO=self.cargo, PYTHON=sys.executable,
                   FAKE_STATE=self.path("state"), FAKE_VALUES=self.write_json("values.json", values))
        env.pop("CARGO_TARGET_DIR", None)
        env.pop("BENCH_PREVIOUS", None)
        env.update(extra)
        return subprocess.run(["bash", self.path("devtools", "bench", "run.sh")] + list(args), cwd=self.tmp, env=env,
                              stdout=subprocess.PIPE, stderr=subprocess.STDOUT, universal_newlines=True)

    def calls(self):
        with open(self.path("state.log")) as f:
            return [json.loads(line) for line in f]

    def baseline(self, measures):
        with open(self.path("devtools", "bench", "baselines", "fake-crate.json"), "w") as f:
            json.dump(doc(measures, "fake-crate"), f)

    def test_first_run_prints_result_and_runs_only_bench_targets(self):
        r = self.run_sh({"hot/a": [100, 300, 200], "hot/b": [5, 5, 5]})
        self.assertEqual(r.returncode, 0, r.stdout)
        self.assertIn("=== RESULT fake-crate\n", r.stdout)
        self.assertIn("=== END", r.stdout)
        res = load(self.path("devtools", "bench", "results", "fake-crate.json"))
        self.assertEqual(res["runs"], 3)
        self.assertEqual(res["measures"]["hot/a"], {"median_ns": 200, "runs_ns": [100, 300, 200]})
        calls = self.calls()
        self.assertEqual(len(calls), 3)
        for c in calls:
            self.assertEqual(c[:5], ["bench", "-p", "fake-crate", "--locked", "--bench"])
            self.assertEqual(c[5], "hot")
            self.assertEqual(c[c.index("--") + 1:],
                             ["--warm-up-time", "2", "--measurement-time", "5", "--sample-size", "50", "--noplot"])

    def test_noisy_regression_recovers_on_rerun(self):
        self.baseline({"hot/a": 100.0, "hot/b": 5.0})
        r = self.run_sh({"hot/a": [150, 150, 150, 105], "hot/b": [5, 5, 5, 999]})
        self.assertEqual(r.returncode, 0, r.stdout)
        rerun = self.calls()[3]
        self.assertEqual(rerun[-1], "^(hot/a)$")
        res = load(self.path("devtools", "bench", "results", "fake-crate.json"))
        self.assertEqual(res["measures"]["hot/a"]["median_ns"], 105)
        self.assertEqual(res["measures"]["hot/a"]["rerun_ns"], 105)
        self.assertEqual(res["measures"]["hot/b"]["median_ns"], 5)
        self.assertEqual(r.stdout.count("=== RESULT fake-crate"), 2)

    def test_rerun_snapshot_holds_only_filtered_ids(self):
        self.baseline({"hot/a": 100.0, "hot/b": 5.0})
        self.seed_stale("hot/b", 5.0)
        r = self.run_sh({"hot/a": [150, 150, 150, 105], "hot/b": [5, 5, 5, 999]})
        self.assertEqual(r.returncode, 0, r.stdout)
        rerun = load(self.path("devtools", "bench", "results", ".work", "fake-crate-rerun.json"))
        self.assertEqual(rerun, {"hot/a": 105})
        res = load(self.path("devtools", "bench", "results", "fake-crate.json"))
        self.assertNotIn("rerun_ns", res["measures"]["hot/b"])

    def test_stale_failing_list_is_not_rerun(self):
        self.baseline({"hot/a": 100.0})
        os.makedirs(self.path("devtools", "bench", "results", ".work"))
        with open(self.path("devtools", "bench", "results", ".work", "fake-crate-failing.txt"), "w") as f:
            f.write("hot/stale\n")
        with open(self.path("devtools", "bench", "alarms.toml"), "w") as f:
            f.write("this is [not toml\n")
        r = self.run_sh({"hot/a": [100, 100, 100]})
        self.assertEqual(r.returncode, 1, r.stdout)
        self.assertEqual(len(self.calls()), 3)
        self.assertNotIn("hot/stale", r.stdout)

    def test_real_regression_fails(self):
        self.baseline({"hot/a": 100.0, "hot/b": 5.0})
        r = self.run_sh({"hot/a": [150, 150, 150, 150], "hot/b": [5, 5, 5, 5]})
        self.assertEqual(r.returncode, 1, r.stdout)
        self.assertEqual(len(self.calls()), 4)
        self.assertIn("REGRESSED", r.stdout)

    def seed_stale(self, full_id, ns):
        """Leave a criterion result from an earlier invocation in target/."""
        d = self.path("target", "criterion", "stale", "new")
        os.makedirs(d)
        with open(os.path.join(d, "benchmark.json"), "w") as f:
            json.dump({"full_id": full_id}, f)
        with open(os.path.join(d, "estimates.json"), "w") as f:
            json.dump({"median": {"point_estimate": ns}}, f)

    def test_missing_id_fails_without_rerun(self):
        self.baseline({"hot/a": 100.0, "hot/gone": 5.0})
        # A stale result for the deleted bench must not hide it: run.sh clears
        # the criterion dir before every run.
        self.seed_stale("hot/gone", 5.0)
        r = self.run_sh({"hot/a": [100, 100, 100]})
        self.assertEqual(r.returncode, 1, r.stdout)
        self.assertEqual(len(self.calls()), 3)
        self.assertIn("MISSING", r.stdout)

    def test_previous_night_decides_a_ratio_regression(self):
        self.baseline({"hot/a": 100.0})
        values = {"hot/a": [150, 150, 150, 150]}
        os.makedirs(self.path("prev"))
        r = self.run_sh(values, env={"BENCH_PREVIOUS": self.path("prev")})
        self.assertEqual(r.returncode, 0, r.stdout)
        self.assertIn("REGRESSED-ONCE", r.stdout)
        with open(self.path("prev", "fake-crate.json"), "w") as f:
            json.dump(doc({"hot/a": 150.0}, "fake-crate"), f)
        r = self.run_sh(values, env={"BENCH_PREVIOUS": self.path("prev")})
        self.assertEqual(r.returncode, 1, r.stdout)

    def test_update_writes_baseline(self):
        self.baseline({"hot/a": 1.0})
        r = self.run_sh({"hot/a": [150, 150, 150]}, "--update")
        self.assertEqual(r.returncode, 0, r.stdout)
        base = load(self.path("devtools", "bench", "baselines", "fake-crate.json"))
        self.assertEqual(base["measures"]["hot/a"]["median_ns"], 150)

    def test_named_crate_and_unknown_flag(self):
        r = self.run_sh({"hot/a": [1, 1, 1]}, "fake-crate")
        self.assertEqual(r.returncode, 0, r.stdout)
        r = self.run_sh({"hot/a": [1]}, "--bogus")
        self.assertEqual(r.returncode, 2, r.stdout)
        r = self.run_sh({"hot/a": [1]}, "no-such-crate")
        self.assertNotEqual(r.returncode, 0, r.stdout)


if __name__ == "__main__":
    unittest.main()
