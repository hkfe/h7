#!/usr/bin/env python3
"""Compare the devbox build backends: stock cargo against justrust.

    python infra/devbox/bench/bench.py [--backend cargo|justrust ...]
                                       [--scenario KEY ...] [--log FILE]

Run it from the repo root, on a machine set up for `devbox` (see
infra/devbox/README.md). Each scenario goes through `devbox run --backend
<backend>`, so it measures what agents see: shipping the code, the queue and
the build on the box. It prints a table of wall times and, with both
backends, the cargo/justrust speedup. justrust becomes the default only if it
is at least 1.5x faster and gives the same results as CI (the design spec,
"Build backend").

Scenarios:
  warm-test      `cargo test -p h7-server` once untimed, then timed again.
  concurrent-10  10 builds of the same commit at once, like ten agents on one
                 stack; the time is until the last one ends.
  cold-clone     a workspace build into a fresh, empty target dir, as for a
                 new checkout. sccache stays shared, as it is for agents.
                 The target dir is removed afterwards.

All output from `devbox run` goes to the log file (default
devbox-bench.log). A failed run shows its exit code in the table, and its
job id (for `devbox logs <job_id>`) after it. Standard library only.
"""

import argparse
import os
import re
import sys
import threading
import time
import uuid
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent.parent
TOOLS = ROOT / "tools"

BACKENDS = ("cargo", "justrust")
SPEEDUP_BAR = 1.5


class Scenario:
    def __init__(self, key, command, concurrency=1, warmup=None, cleanup=None):
        self.key = key
        self.command = command
        self.concurrency = concurrency
        # Run untimed before (warmup) and after (cleanup) the timed command.
        self.warmup = warmup
        self.cleanup = cleanup


# Stands for a fresh directory, made up anew for each run of a scenario.
COLD_DIR = "<cold-dir>"


def _cold_dir():
    # Under /tmp on the box, which `builder` may write.
    return "/tmp/devbox-bench/cold-" + uuid.uuid4().hex[:12]


def _fill(command, cold):
    return [cold if part == COLD_DIR else part for part in command] if command else command


def _scenarios():
    warm = ["cargo", "test", "-p", "h7-server", "--locked"]
    build = ["cargo", "build", "--workspace", "--locked"]
    cold = COLD_DIR
    return [
        Scenario("warm-test", warm, warmup=warm),
        Scenario("concurrent-10", build, concurrency=10),
        Scenario(
            "cold-clone",
            build + ["--target-dir", cold],
            cleanup=["cargo", "clean", "--target-dir", cold],
        ),
    ]


SCENARIOS = _scenarios()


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
    import subprocess

    env = dict(os.environ)
    env["PYTHONPATH"] = str(TOOLS) + os.pathsep + env.get("PYTHONPATH", "")
    flags = getattr(subprocess, "CREATE_NO_WINDOW", 0)
    proc = subprocess.run(
        argv, cwd=str(ROOT), env=env, stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE, stderr=subprocess.STDOUT, creationflags=flags,
    )
    log.write(proc.stdout)
    return proc.returncode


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
    cold = _cold_dir()
    warmup, command, cleanup = (_fill(c, cold) for c in (scenario.warmup, scenario.command, scenario.cleanup))
    if warmup:
        code, ids = _one(runner, backend, warmup, log, lock)
        if code != 0:
            return Result(scenario.key, backend, None, [code], ids)

    outcomes = [None] * scenario.concurrency

    def work(i):
        outcomes[i] = _one(runner, backend, command, log, lock)

    start = clock()
    threads = [threading.Thread(target=work, args=(i,)) for i in range(scenario.concurrency)]
    for t in threads:
        t.start()
    for t in threads:
        t.join()
    seconds = clock() - start

    if cleanup:
        _one(runner, backend, cleanup, log, lock)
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
    p.add_argument("--log", default="devbox-bench.log", help="where the runs' output goes")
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
        log = open(args.log, "ab")
    try:
        results = []
        for scenario in SCENARIOS:
            if scenario.key not in args.scenarios:
                continue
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
