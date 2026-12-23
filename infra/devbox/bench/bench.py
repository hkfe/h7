#!/usr/bin/env python3
"""Compare the devbox build backends: stock cargo against justrust.

    python infra/devbox/bench/bench.py [--backend cargo|justrust ...]
                                       [--scenario KEY ...] [--log FILE]

Run it on a machine set up for `devbox` (see infra/devbox/README.md), from
any directory and in any shell. Each scenario goes through `devbox run
--backend <backend>` from this checkout, so it measures what agents see:
shipping the code, the queue and the build on the box. It prints a table of
wall times and, with both backends, the cargo/justrust speedup. justrust
becomes the default only if it is at least 1.5x faster and gives the same
results as CI (the design spec, "Build backend").

Scenarios:
  warm-test      `cargo test -p h7-server` once untimed, then timed again.
  concurrent-10  10 builds of the same commit at once, like ten agents on one
                 stack; the time is until the last one ends.
  cold-clone     one workspace build, as for a new checkout.

concurrent-10 and cold-clone build into fresh target dirs (one per build)
under /srv/devbox/bench, on the box's data disk, after an untimed build of
the same commit has filled sccache. So both backends start from the same
state, whichever runs first: empty target dirs and a warm sccache (shared,
as it is for agents). The dirs are removed afterwards, and a new benchmark
first removes any that an interrupted one left behind, so run one at a time.

All output from `devbox run` goes to the log file (default
h7-devbox-bench.log in the temp dir). A log inside the checkout that git
does not ignore is refused, because `devbox run` would ship it in every
patch. A failed run shows its exit code in the table, and its job id (for
`devbox logs <job_id>`) after it. Standard library only.
"""

import argparse
import os
import re
import subprocess
import sys
import tempfile
import threading
import time
import uuid
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent.parent
TOOLS = ROOT / "tools"

BACKENDS = ("cargo", "justrust")
SPEEDUP_BAR = 1.5
DEFAULT_LOG = os.path.join(tempfile.gettempdir(), "h7-devbox-bench.log")

# On the box's data disk (builder may make entries in /srv/devbox), not in
# /tmp on the smaller OS disk.
BENCH_ROOT = "/srv/devbox/bench"
# Stands for a new, empty target dir: each job gets its own.
FRESH_DIR = "<fresh-dir>"
# Stands for the dir that holds one scenario run's fresh dirs.
RUN_DIR = "<run-dir>"
# Target dirs are always removed with stock cargo, whatever the backend.
CLEAN_BACKEND = "cargo"
SWEEP = ["cargo", "clean", "--target-dir", BENCH_ROOT]


class Scenario:
    def __init__(self, key, command, concurrency=1, warmup=None, cleanup=None):
        self.key = key
        self.command = command
        self.concurrency = concurrency
        # Run untimed before (warmup) and after (cleanup) the timed command.
        self.warmup = warmup
        self.cleanup = cleanup

    @property
    def uses_bench_dirs(self):
        return any(RUN_DIR in c or FRESH_DIR in c for c in (self.command, self.warmup, self.cleanup) if c)


def _scenarios():
    warm = ["cargo", "test", "-p", "h7-server", "--locked"]
    fresh = ["cargo", "build", "--workspace", "--locked", "--target-dir", FRESH_DIR]
    clean = ["cargo", "clean", "--target-dir", RUN_DIR]
    return [
        Scenario("warm-test", warm, warmup=warm),
        Scenario("concurrent-10", fresh, concurrency=10, warmup=fresh, cleanup=clean),
        Scenario("cold-clone", fresh, warmup=fresh, cleanup=clean),
    ]


SCENARIOS = _scenarios()


class _Dirs:
    """Fills in the placeholders for one scenario run: a run dir under
    BENCH_ROOT, and a new dir inside it each time FRESH_DIR comes up."""

    def __init__(self):
        self.run = BENCH_ROOT + "/" + uuid.uuid4().hex[:12]
        self.count = 0
        self.lock = threading.Lock()

    def _fresh(self):
        with self.lock:
            self.count += 1
            return "%s/%d" % (self.run, self.count)

    def fill(self, command):
        if not command:
            return command
        out = []
        for part in command:
            if part == FRESH_DIR:
                part = self._fresh()
            elif part == RUN_DIR:
                part = self.run
            out.append(part)
        return out


class Result:
    def __init__(self, key, backend, seconds, codes, job_ids):
        self.key = key
        self.backend = backend
        self.seconds = seconds  # None when the timed run never started
        self.codes = codes
        self.job_ids = job_ids

    @property
    def ok(self):
        return self.seconds is not None and bool(self.codes) and all(c == 0 for c in self.codes)


JOB_LINE = re.compile(rb"^devbox: job (\S+)\s*$", re.MULTILINE)


def parse_job_ids(output):
    """The job ids from `devbox: job <job_id>` lines, which `devbox-job run`
    prints first."""
    return [m.group(1).decode("utf-8", "replace") for m in JOB_LINE.finditer(output)]


def devbox_argv(backend, command):
    return [sys.executable, "-m", "devbox", "run", "--backend", backend, "--", *command]


def run_devbox(argv, log):
    """Run `devbox run` from the repo root, its output into `log`."""
    env = dict(os.environ)
    env["PYTHONPATH"] = str(TOOLS) + os.pathsep + env.get("PYTHONPATH", "")
    flags = getattr(subprocess, "CREATE_NO_WINDOW", 0)
    proc = subprocess.run(
        argv, cwd=str(ROOT), env=env, stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE, stderr=subprocess.STDOUT, creationflags=flags,
    )
    log.write(proc.stdout)
    return proc.returncode


def log_problem(path, root=ROOT):
    """Why `path` cannot be the log, or None. `devbox run` ships every file
    in the checkout that git does not ignore, so a log there would grow every
    patch and soon pass the command line limit (exit 125)."""
    full = Path(os.path.abspath(path))
    try:
        rel = full.relative_to(Path(os.path.abspath(str(root))))
    except ValueError:
        return None
    flags = getattr(subprocess, "CREATE_NO_WINDOW", 0)
    ignored = subprocess.run(
        ["git", "-C", str(root), "check-ignore", "-q", "--", rel.as_posix()],
        stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, creationflags=flags,
    )
    if ignored.returncode == 0:
        return None
    return ("the log %s is in the checkout and not ignored by git, so devbox run would ship it; "
            "use a path outside the checkout (default %s)" % (full, DEFAULT_LOG))


class _Capture:
    """A per-run buffer: kept for the job ids, then copied to the shared log."""

    def __init__(self):
        self.data = b""

    def write(self, chunk):
        self.data += chunk


def _one(runner, backend, command, log, lock):
    capture = _Capture()
    code = runner(devbox_argv(backend, command), capture)
    with lock:
        log.write(capture.data)
        log.flush()
    return code, parse_job_ids(capture.data)


def run_scenario(scenario, backend, runner, clock, log):
    lock = threading.Lock()
    dirs = _Dirs()
    try:
        if scenario.warmup:
            code, ids = _one(runner, backend, dirs.fill(scenario.warmup), log, lock)
            if code != 0:
                return Result(scenario.key, backend, None, [code], ids)

        commands = [dirs.fill(scenario.command) for _ in range(scenario.concurrency)]
        # A run that raised has no exit code of its own.
        outcomes = [(-1, [])] * scenario.concurrency

        def work(i):
            outcomes[i] = _one(runner, backend, commands[i], log, lock)

        start = clock()
        # Daemon threads, so Ctrl-C ends the benchmark at once.
        threads = [threading.Thread(target=work, args=(i,), daemon=True) for i in range(scenario.concurrency)]
        for t in threads:
            t.start()
        for t in threads:
            t.join()
        seconds = clock() - start
    finally:
        # Also after a failure or Ctrl-C. Jobs still running on the box can
        # leave files behind; the next benchmark's sweep removes them.
        if scenario.cleanup:
            _one(runner, CLEAN_BACKEND, dirs.fill(scenario.cleanup), log, lock)
    codes = [o[0] for o in outcomes]
    ids = [i for o in outcomes for i in o[1]]
    return Result(scenario.key, backend, seconds, codes, ids)


def _cell(result):
    if result is None:
        return "-"
    if not result.ok:
        bad = [c for c in result.codes if c != 0]
        return "failed (exit %d)" % (bad[0] if bad else 0)
    return "%.1fs" % result.seconds


def format_table(results, backends):
    by_key = {}
    order = []
    for r in results:
        if r.key not in by_key:
            by_key[r.key] = {}
            order.append(r.key)
        by_key[r.key][r.backend] = r
    header = ["scenario", *backends]
    speedup = "cargo" in backends and "justrust" in backends
    if speedup:
        header.append("speedup")
    rows = []
    for key in order:
        row = [key] + [_cell(by_key[key].get(b)) for b in backends]
        if speedup:
            cargo, jr = by_key[key].get("cargo"), by_key[key].get("justrust")
            if cargo and jr and cargo.ok and jr.ok and jr.seconds > 0:
                row.append("%.2fx" % (cargo.seconds / jr.seconds))
            else:
                row.append("-")
        rows.append(row)
    widths = [max(len(r[i]) for r in [header] + rows) for i in range(len(header))]
    lines = [header, ["-" * w for w in widths]] + rows
    return "\n".join("  ".join(c.ljust(w) for c, w in zip(line, widths)).rstrip() for line in lines) + "\n"


def parse_args(argv):
    keys = [s.key for s in SCENARIOS]
    p = argparse.ArgumentParser(
        prog="bench.py", description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    p.add_argument("--backend", dest="backends", action="append", choices=BACKENDS,
                   help="a backend to run (repeatable; default: both)")
    p.add_argument("--scenario", dest="scenarios", action="append", choices=keys,
                   help="a scenario to run (repeatable; default: all)")
    p.add_argument("--log", default=DEFAULT_LOG,
                   help="where the runs' output goes, outside the checkout (default: %(default)s)")
    args = p.parse_args(argv)
    args.backends = args.backends or list(BACKENDS)
    args.scenarios = args.scenarios or keys
    return args


def main(argv=None, runner=None, clock=None, out=None, log=None):
    args = parse_args(argv)
    runner = runner or run_devbox
    clock = clock or time.monotonic
    out = out or sys.stdout
    own_log = log is None
    if own_log:
        problem = log_problem(args.log)
        if problem:
            out.write("bench.py: %s\n" % problem)
            return 2
        log = open(args.log, "ab")
    selected = [s for s in SCENARIOS if s.key in args.scenarios]
    try:
        if any(s.uses_bench_dirs for s in selected):
            out.write("removing target dirs left by earlier benchmarks\n")
            out.flush()
            _one(runner, CLEAN_BACKEND, SWEEP, log, threading.Lock())
        results = []
        for scenario in selected:
            for backend in args.backends:
                out.write("running %s on %s\n" % (scenario.key, backend))
                out.flush()
                results.append(run_scenario(scenario, backend, runner, clock, log))
    finally:
        if own_log:
            log.close()
    out.write("\n" + format_table(results, args.backends))
    failed = [r for r in results if not r.ok]
    for r in failed:
        jobs = ", ".join(r.job_ids) or "no job id"
        out.write("%s on %s failed (%s); see devbox logs <job_id>\n" % (r.key, r.backend, jobs))
    if not failed and "cargo" in args.backends and "justrust" in args.backends:
        out.write("justrust needs at least %.1fx on every scenario, and CI's results, to become the default.\n"
                  % SPEEDUP_BAR)
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
