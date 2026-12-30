"""The compat matrix, devtools/registry/compat.py: which command runs a
plugin's specs on each H7, the results file of one run, and compat.json
merged from recorded results. Temp trees and a fake runner only."""

import contextlib
import importlib.util
import io
import json
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "devtools" / "registry" / "compat.py"

spec = importlib.util.spec_from_file_location("compat", SCRIPT)
compat = importlib.util.module_from_spec(spec)
sys.modules["compat"] = compat
spec.loader.exec_module(compat)

# Recorded results files, as the weekly run writes them.
RELEASE = {
    "h7": "0.5.0",
    "results": {
        "git": {"version": "0.4.0", "result": "pass"},
        "status": {"version": "0.3.0", "result": "fail"},
    },
}
STAGING = {
    "h7": "0.6.0-dev",
    "results": {
        "git": {"version": "0.4.0", "result": "pass"},
        "status": {"version": "0.3.0", "result": "timeout"},
    },
}


def recorded(*files):
    return [compat.read_results(data, f"results-{i}.json") for i, data in enumerate(files)]


class Plugins:
    """A temp plugins/ with <name>/plugin.toml folders."""

    def __init__(self, **versions):
        self.temp = tempfile.TemporaryDirectory()
        self.root = Path(self.temp.name)
        for name, version in versions.items():
            (self.root / name).mkdir()
            (self.root / name / "plugin.toml").write_text(
                f'name = "{name}"\nversion = "{version}"\n', encoding="utf-8"
            )
        (self.root / "registry.toml").write_text("", encoding="utf-8")


class CommandTest(unittest.TestCase):
    def test_0_6_and_later_use_plugin_test(self):
        folder = Path("plugins/git")
        self.assertEqual(compat.test_command("0.6.0", "h7-server", folder), ["h7-server", "plugin", "test", str(folder)])
        self.assertEqual(compat.test_command("0.6.0-dev", "h7-server", folder)[1:3], ["plugin", "test"])
        self.assertEqual(compat.test_command("0.7.1", "h7-server", folder)[1:3], ["plugin", "test"])

    def test_older_ones_use_plugin_dash_test(self):
        folder = Path("plugins/git")
        for h7 in ("0.5.0", "0.4.1", "0.3.0"):
            self.assertEqual(compat.test_command(h7, "bin", folder), ["bin", "plugin-test", str(folder)], h7)

    def test_a_bad_version_is_refused(self):
        with self.assertRaises(compat.CompatError):
            compat.test_command("staging", "bin", Path("x"))


class RunTest(unittest.TestCase):
    def setUp(self):
        self.p = Plugins(git="0.4.0", status="0.3.0", themes="1.0.0")
        self.addCleanup(self.p.temp.cleanup)
        self.ran = []

    def runner(self, outcomes):
        def run(command, timeout):
            self.ran.append((command, timeout))
            return outcomes[Path(command[-1]).name]

        return run

    def quiet(self, *args, **kwargs):
        with contextlib.redirect_stdout(io.StringIO()):
            return compat.run(*args, **kwargs)

    def test_each_folder_is_run_once_on_the_h7(self):
        outcomes = {"git": "pass", "status": "fail", "themes": "timeout"}
        data = self.quiet("0.5.0", "h7-server", self.p.root, runner=self.runner(outcomes))
        self.assertEqual(
            data,
            {
                "h7": "0.5.0",
                "results": {
                    "git": {"version": "0.4.0", "result": "pass"},
                    "status": {"version": "0.3.0", "result": "fail"},
                    "themes": {"version": "1.0.0", "result": "timeout"},
                },
            },
        )
        self.assertEqual([c[1] for c, _ in self.ran], ["plugin-test"] * 3)
        self.assertEqual({t for _, t in self.ran}, {compat.TIMEOUT})
        # What it writes is a results file merge reads.
        self.assertEqual(compat.read_results(data, "x")[0], "0.5.0")

    def test_only_limits_the_run(self):
        data = self.quiet("0.6.0-dev", "b", self.p.root, ["git", "themes"], 30, runner=self.runner({"git": "pass", "themes": "pass"}))
        self.assertEqual(sorted(data["results"]), ["git", "themes"])
        self.assertEqual(self.ran[0], (["b", "plugin", "test", str(self.p.root / "git")], 30))
        with self.assertRaises(compat.CompatError):
            self.quiet("0.5.0", "b", self.p.root, ["nope"], runner=self.runner({}))

    def test_the_real_runner_reads_the_exit_code(self):
        exe = sys.executable
        self.assertEqual(compat.run_one([exe, "-c", "pass"], 30), "pass")
        self.assertEqual(compat.run_one([exe, "-c", "raise SystemExit(1)"], 30), "fail")
        self.assertEqual(compat.run_one([exe, "-c", "import time; time.sleep(5)"], 1), "timeout")
        self.assertEqual(compat.run_one([str(self.p.root / "no-such-binary")], 30), "fail")
        # Each run gets its own empty H7 home.
        code = "import os, sys; sys.exit(0 if not os.listdir(os.environ['H7_HOME']) else 1)"
        self.assertEqual(compat.run_one([exe, "-c", code], 30), "pass")


class MergeTest(unittest.TestCase):
    def test_recorded_results_make_the_matrix(self):
        data = compat.merge(recorded(STAGING, RELEASE), checked="2026-12-30")
        self.assertEqual(
            data,
            {
                "format": 1,
                "checked": "2026-12-30",
                "h7": ["0.5.0", "0.6.0-dev"],
                "plugins": {
                    "git": {"0.4.0": {"0.5.0": "pass", "0.6.0-dev": "pass"}},
                    "status": {"0.3.0": {"0.5.0": "fail", "0.6.0-dev": "timeout"}},
                },
            },
        )
        self.assertEqual(
            compat.works_with(data),
            {"git": {"0.4.0": ["0.5.0", "0.6.0-dev"]}, "status": {"0.3.0": []}},
        )

    def test_the_previous_matrix_keeps_releases_and_drops_staging(self):
        previous = {
            "git": {
                # An older version: no folder holds it, so this run cannot check it.
                "0.3.0": {"0.4.1": "pass", "0.6.0-dev": "pass"},
                # Checked on a release that is no longer one of the last three.
                "0.4.0": {"0.4.0": "pass", "0.5.0": "fail", "0.6.0-dev": "fail"},
            },
            # Staging only: nothing left.
            "old": {"1.0.0": {"0.6.0-dev": "pass"}},
        }
        data = compat.merge(recorded(RELEASE, STAGING), previous, "2027-01-06")
        self.assertEqual(
            data["plugins"]["git"],
            {
                "0.3.0": {"0.4.1": "pass"},
                "0.4.0": {"0.4.0": "pass", "0.5.0": "pass", "0.6.0-dev": "pass"},
            },
        )
        self.assertNotIn("old", data["plugins"])
        self.assertEqual(data["h7"], ["0.5.0", "0.6.0-dev"])

    def test_bad_results_are_refused(self):
        bad = [
            {"h7": "0.5.0"},
            {"h7": "staging", "results": {}},
            {"h7": "0.5.0", "results": {"git": {"result": "pass"}}},
            {"h7": "0.5.0", "results": {"git": {"version": "0.4.0", "result": "ok"}}},
        ]
        for data in bad:
            with self.assertRaises(compat.CompatError, msg=data):
                compat.read_results(data, "x.json")
        with self.assertRaises(compat.CompatError):
            compat.merge(recorded(RELEASE, RELEASE))
        with self.assertRaises(compat.CompatError):
            compat.read_previous({"format": 2, "plugins": {}}, "compat.json")

    def test_the_summary_has_one_row_per_checked_version(self):
        previous = {"git": {"0.3.0": {"0.4.1": "pass"}}}
        text = compat.summary(compat.merge(recorded(RELEASE, STAGING), previous))
        self.assertIn("| Plugin | Version | 0.5.0 | 0.6.0-dev |", text)
        self.assertIn("| git | 0.4.0 | pass | pass |", text)
        self.assertIn("| status | 0.3.0 | fail | timeout |", text)
        # Checked on none of this run's H7s: not in the table.
        self.assertNotIn("| git | 0.3.0", text)


class MainTest(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)

    def main(self, *argv):
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = compat.main(list(argv))
        return code, out.getvalue(), err.getvalue()

    def test_merge_reads_a_folder_of_results_and_the_previous_matrix(self):
        results = self.root / "results"
        for name, data in (("staging/results.json", STAGING), ("0.5.0/results.json", RELEASE)):
            (results / name).parent.mkdir(parents=True)
            (results / name).write_text(json.dumps(data), encoding="utf-8")
        out = self.root / "compat.json"
        summary = self.root / "summary.md"
        argv = ["merge", "--results", str(results), "--out", str(out), "--date", "2026-12-30", "--summary", str(summary)]
        code, text, err = self.main(*argv, "--previous", str(self.root / "none.json"))
        self.assertEqual((code, err), (0, ""))
        self.assertIn("2 plugins on H7 0.5.0, 0.6.0-dev", text)
        first = json.loads(out.read_text(encoding="utf-8"))
        self.assertEqual(first, compat.merge(recorded(STAGING, RELEASE), checked="2026-12-30"))
        self.assertIn("| git | 0.4.0 | pass | pass |", summary.read_text(encoding="utf-8"))
        # The next week reads it back.
        code, _, err = self.main(*argv, "--previous", str(out))
        self.assertEqual((code, err), (0, ""))
        (results / "0.5.0/results.json").write_text("not json", encoding="utf-8")
        code, _, err = self.main(*argv)
        self.assertEqual(code, 1)
        self.assertIn("compat:", err)

    def test_run_writes_a_results_file(self):
        p = Plugins(git="0.4.0")
        self.addCleanup(p.temp.cleanup)
        out = self.root / "out" / "results.json"
        code, _, err = self.main("run", "--h7", "0.6.0-dev", "--bin", str(self.root / "missing"),
                                 "--plugins", str(p.root), "--out", str(out), "--timeout", "5")
        self.assertEqual((code, err), (0, ""))
        self.assertEqual(
            json.loads(out.read_text(encoding="utf-8")),
            {"h7": "0.6.0-dev", "results": {"git": {"version": "0.4.0", "result": "fail"}}},
        )

    def test_usage(self):
        for argv in ([], ["sign"], ["run", "--h7", "0.5.0"], ["merge", "--out"], ["merge", "--results", "a", "--size", "b"]):
            code, _, err = self.main(*argv)
            self.assertEqual(code, 2, argv)
            self.assertIn("usage:", err)


if __name__ == "__main__":
    unittest.main()
