"""The devbox benchmark, infra/devboxes/shared/bench/bench.py: its arguments, the
`devbox run` commands it sends, the job ids it reads from their output and
the table it prints. A fake runner stands in for `devbox run`; nothing here
reaches Azure, ssh or cargo."""

import io
import sys
import threading
import unittest
import unittest.mock
from pathlib import Path

ROOT = Path(__file__).resolve().parents[4]
sys.path.insert(0, str(ROOT / "infra" / "devboxes" / "shared" / "bench"))

import bench  # noqa: E402


class FakeClock:
    """Returns the given times in order."""

    def __init__(self, *times):
        self.times = list(times)

    def __call__(self):
        return self.times.pop(0)


class FakeRunner:
    """Records each `devbox run` it is asked for and answers with an exit
    code (by command, default 0) and some output."""

    def __init__(self, codes=None, output=b""):
        self.codes = codes or {}
        self.output = output
        self.calls = []
        self.lock = threading.Lock()

    def __call__(self, argv, log):
        with self.lock:
            self.calls.append(list(argv))
        log.write(self.output)
        command = argv[argv.index("--") + 1:]
        return self.codes.get(" ".join(command), 0)


def command_of(argv):
    return argv[argv.index("--") + 1:]


def backend_of(argv):
    return argv[argv.index("--backend") + 1]


def target_dir(argv):
    return argv[argv.index("--target-dir") + 1]


class FailBuilds(dict):
    """Runner codes: every `cargo build` fails."""

    def get(self, command, default=0):
        return 1 if command.startswith("cargo build") else default


class ArgsTest(unittest.TestCase):
    def test_defaults_run_every_scenario_on_both_backends(self):
        args = bench.parse_args([])
        self.assertEqual(args.backends, ["cargo", "justrust"])
        self.assertEqual(args.scenarios, [s.key for s in bench.SCENARIOS])

    def test_backends_and_scenarios_can_be_picked(self):
        args = bench.parse_args(["--backend", "cargo", "--scenario", "warm-test", "--scenario", "cold-clone"])
        self.assertEqual(args.backends, ["cargo"])
        self.assertEqual(args.scenarios, ["warm-test", "cold-clone"])

    def test_the_default_log_is_outside_the_checkout(self):
        log = bench.parse_args([]).log
        self.assertFalse(Path(log).resolve().is_relative_to(ROOT))
        self.assertIsNone(bench.log_problem(log))

    def test_a_log_git_would_ship_is_refused(self):
        log = ROOT / "infra" / "devboxes" / "shared" / "bench" / "bench-test.log"
        runner = FakeRunner()
        out = io.StringIO()
        self.assertEqual(bench.main(["--log", str(log)], runner=runner, out=out), 2)
        self.assertEqual(runner.calls, [])
        self.assertFalse(log.exists())
        self.assertIn("not ignored by git", out.getvalue())

    def test_a_gitignored_log_in_the_checkout_is_allowed(self):
        self.assertIsNone(bench.log_problem(ROOT / "target" / "bench.log"))

    def test_unknown_names_are_refused(self):
        for argv in (["--backend", "make"], ["--scenario", "nope"]):
            with self.assertRaises(SystemExit), unittest.mock.patch("sys.stderr", io.StringIO()):
                bench.parse_args(argv)


class ScenarioTest(unittest.TestCase):
    def scenario(self, key):
        return next(s for s in bench.SCENARIOS if s.key == key)

    def test_the_three_scenarios_from_the_spec(self):
        self.assertEqual([s.key for s in bench.SCENARIOS], ["warm-test", "concurrent-10", "cold-clone"])
        warm = self.scenario("warm-test")
        self.assertEqual(warm.command, ["cargo", "test", "-p", "h7-server", "--locked"])
        self.assertEqual(warm.warmup, warm.command)
        self.assertEqual(self.scenario("concurrent-10").concurrency, 10)
        # Every command starts with cargo, so `--backend justrust` swaps it.
        for s in bench.SCENARIOS:
            for command in (s.command, s.warmup, s.cleanup):
                if command:
                    self.assertEqual(command[0], "cargo", s.key)

    def test_devbox_run_argv(self):
        argv = bench.devbox_argv("justrust", ["cargo", "build"])
        self.assertEqual(argv[-6:], ["run", "--backend", "justrust", "--", "cargo", "build"])
        self.assertEqual(argv[:2], [sys.executable, str(bench.CLI)])

    def test_warmup_is_not_timed(self):
        runner = FakeRunner()
        result = bench.run_scenario(self.scenario("warm-test"), "cargo", runner, FakeClock(10.0, 52.5), io.BytesIO())
        self.assertEqual(len(runner.calls), 2)
        self.assertEqual(result.seconds, 42.5)
        self.assertTrue(result.ok)

    def test_concurrent_builds_run_together_and_time_the_slowest(self):
        runner = FakeRunner()
        result = bench.run_scenario(self.scenario("concurrent-10"), "cargo", runner, FakeClock(0.0, 300.0), io.BytesIO())
        warmup, timed, cleanup = runner.calls[0], runner.calls[1:-1], runner.calls[-1]
        self.assertEqual(len(timed), 10)
        self.assertEqual({tuple(c[:c.index("--target-dir")]) for c in timed}, {tuple(warmup[:warmup.index("--target-dir")])})
        self.assertEqual(command_of(cleanup)[:2], ["cargo", "clean"])
        self.assertEqual(result.seconds, 300.0)
        self.assertEqual(result.codes, [0] * 10)

    def test_concurrent_builds_start_from_the_same_state_on_either_backend(self):
        # Slot target dirs persist between jobs, so without fresh dirs the
        # second backend would find the commit built by the first.
        runner = FakeRunner()
        scenario = self.scenario("concurrent-10")
        bench.run_scenario(scenario, "cargo", runner, FakeClock(0.0, 1.0), io.BytesIO())
        first = list(runner.calls)
        runner.calls.clear()
        bench.run_scenario(scenario, "justrust", runner, FakeClock(0.0, 1.0), io.BytesIO())
        second = list(runner.calls)
        for calls, backend in ((first, "cargo"), (second, "justrust")):
            builds = calls[:-1]
            # An untimed warmup fills sccache first, whichever backend ran before.
            self.assertEqual(len(builds), 11)
            self.assertTrue(all(backend_of(c) == backend for c in builds))
            dirs = [target_dir(c) for c in builds]
            self.assertEqual(len(set(dirs)), 11)
            run_dir = target_dir(calls[-1])
            self.assertTrue(run_dir.startswith(bench.BENCH_ROOT + "/"))
            self.assertTrue(all(d.startswith(run_dir + "/") for d in dirs))
        used = {target_dir(c) for c in first}
        self.assertFalse(used & {target_dir(c) for c in second})

    def test_cold_clone_uses_a_fresh_target_dir_and_cleans_it(self):
        runner = FakeRunner()
        bench.run_scenario(self.scenario("cold-clone"), "justrust", runner, FakeClock(0.0, 1.0), io.BytesIO())
        warmup, timed, cleanup = runner.calls
        self.assertNotEqual(target_dir(warmup), target_dir(timed))
        self.assertEqual(command_of(cleanup)[:2], ["cargo", "clean"])
        self.assertTrue(target_dir(timed).startswith(target_dir(cleanup) + "/"))
        # Removing dirs never depends on justrust.
        self.assertEqual(backend_of(cleanup), "cargo")
        # The next run gets a new dir, so it is cold even if a cleanup failed.
        bench.run_scenario(self.scenario("cold-clone"), "cargo", runner, FakeClock(0.0, 1.0), io.BytesIO())
        dirs = {target_dir(c) for c in runner.calls}
        self.assertEqual(len(dirs), 6)
        self.assertFalse(dirs & {bench.FRESH_DIR, bench.RUN_DIR})

    def test_bench_dirs_are_on_the_data_disk(self):
        self.assertTrue(bench.BENCH_ROOT.startswith("/srv/devbox/"))
        self.assertEqual(bench.SWEEP, ["cargo", "clean", "--target-dir", bench.BENCH_ROOT])

    def test_cleanup_runs_when_interrupted(self):
        scenario = self.scenario("cold-clone")

        def runner(argv, log):
            calls.append(list(argv))
            if command_of(argv)[1] == "build":
                raise KeyboardInterrupt
            return 0

        calls = []
        with self.assertRaises(KeyboardInterrupt):
            bench.run_scenario(scenario, "cargo", runner, FakeClock(0.0, 1.0), io.BytesIO())
        self.assertEqual(command_of(calls[-1])[:2], ["cargo", "clean"])

    def test_cleanup_runs_when_the_warmup_fails(self):
        runner = FakeRunner()
        runner.codes = FailBuilds()
        result = bench.run_scenario(self.scenario("cold-clone"), "cargo", runner, FakeClock(), io.BytesIO())
        self.assertIsNone(result.seconds)
        self.assertEqual(len(runner.calls), 2)
        self.assertEqual(command_of(runner.calls[-1])[:2], ["cargo", "clean"])

    def test_a_failed_run_is_reported_with_its_job_id(self):
        command = " ".join(self.scenario("warm-test").command)
        runner = FakeRunner(codes={command: 101}, output=b"devbox: job 20261223-abc\ncompiling\n")
        result = bench.run_scenario(self.scenario("warm-test"), "cargo", runner, FakeClock(0.0, 5.0), io.BytesIO())
        self.assertFalse(result.ok)
        self.assertEqual(result.codes, [101])
        self.assertEqual(result.job_ids, ["20261223-abc"])

    def test_a_failed_warmup_skips_the_timed_run(self):
        command = " ".join(self.scenario("warm-test").command)
        runner = FakeRunner(codes={command: 1})
        result = bench.run_scenario(self.scenario("warm-test"), "cargo", runner, FakeClock(), io.BytesIO())
        self.assertEqual(len(runner.calls), 1)
        self.assertFalse(result.ok)
        self.assertIsNone(result.seconds)


class ParseTest(unittest.TestCase):
    def test_job_ids_come_from_the_devbox_job_lines(self):
        text = (
            b"devbox: job 7f3a\n"
            b"devbox: queued, position 2\n"
            b"   Compiling h7-core\n"
            b"note: devbox: job lookalike in output\n"
            b"devbox: job 9c1e\r\n"
        )
        self.assertEqual(bench.parse_job_ids(text), ["7f3a", "9c1e"])

    def test_no_job_line(self):
        self.assertEqual(bench.parse_job_ids(b"devbox: VM is deallocated; starting it\n"), [])


class TableTest(unittest.TestCase):
    def result(self, key, backend, seconds, codes=(0,)):
        return bench.Result(key, backend, seconds, list(codes), [])

    def test_table_with_speedup(self):
        results = [
            self.result("warm-test", "cargo", 90.0),
            self.result("warm-test", "justrust", 45.0),
            self.result("cold-clone", "cargo", 600.24),
            self.result("cold-clone", "justrust", 500.0),
        ]
        table = bench.format_table(results, ["cargo", "justrust"])
        self.assertEqual(
            table.splitlines(),
            [
                "scenario    cargo   justrust  speedup",
                "----------  ------  --------  -------",
                "warm-test   90.0s   45.0s     2.00x",
                "cold-clone  600.2s  500.0s    1.20x",
            ],
        )

    def test_failed_runs_show_their_exit_code_and_no_speedup(self):
        results = [
            self.result("warm-test", "cargo", 90.0),
            self.result("warm-test", "justrust", 3.0, codes=(0, 101)),
        ]
        lines = bench.format_table(results, ["cargo", "justrust"]).splitlines()
        self.assertEqual(lines[2].split(), ["warm-test", "90.0s", "failed", "(exit", "101)", "-"])

    def test_one_backend_has_no_speedup_column(self):
        table = bench.format_table([self.result("warm-test", "cargo", 1.0)], ["cargo"])
        self.assertEqual(table.splitlines()[0].split(), ["scenario", "cargo"])


class MainTest(unittest.TestCase):
    def test_main_runs_each_backend_and_prints_the_table(self):
        runner = FakeRunner()
        out = io.StringIO()
        times = [0.0, 10.0, 0.0, 5.0]
        code = bench.main(
            ["--scenario", "warm-test"], runner=runner, clock=FakeClock(*times), out=out, log=io.BytesIO()
        )
        self.assertEqual(code, 0)
        backends = [c[c.index("--backend") + 1] for c in runner.calls]
        self.assertEqual(backends, ["cargo", "cargo", "justrust", "justrust"])
        self.assertIn("warm-test  10.0s  5.0s      2.00x", out.getvalue())

    def test_main_first_removes_dirs_left_by_an_interrupted_benchmark(self):
        runner = FakeRunner()
        bench.main(["--scenario", "cold-clone", "--backend", "justrust"], runner=runner,
                   clock=FakeClock(0.0, 1.0), out=io.StringIO(), log=io.BytesIO())
        self.assertEqual(command_of(runner.calls[0]), bench.SWEEP)
        self.assertEqual(backend_of(runner.calls[0]), "cargo")
        self.assertEqual(len(runner.calls), 4)

    def test_main_fails_when_a_run_fails(self):
        command = " ".join(bench.SCENARIOS[0].command)
        out = io.StringIO()
        code = bench.main(
            ["--scenario", "warm-test", "--backend", "cargo"],
            runner=FakeRunner(codes={command: 2}),
            clock=FakeClock(),
            out=out,
            log=io.BytesIO(),
        )
        self.assertEqual(code, 1)
        self.assertIn("failed (exit 2)", out.getvalue())


if __name__ == "__main__":
    unittest.main()
