"""Shared test helpers: puts the package on the path, gives a temp box
layout and a fake command runner, so no test runs git or cargo."""

import asyncio
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from devbox_scheduler.config import Config, Paths  # noqa: E402

POSIX = sys.platform != "win32"


class TempBox(unittest.TestCase):
    """A temp dir standing in for /srv/devbox and /run/devbox."""

    def setUp(self):
        self._dir = tempfile.TemporaryDirectory()
        self.tmp = Path(self._dir.name)
        # tmp stands in for /tmp, so no test sweeps the real one.
        self.paths = Paths(
            root=self.tmp / "srv", run=self.tmp / "run", tmp=self.tmp / "tmp", preempt=self.tmp / "spot" / "preempt"
        )
        self.paths.ensure()
        self.paths.tmp.mkdir()

    def tearDown(self):
        self._dir.cleanup()


class AsyncTempBox(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        self._dir = tempfile.TemporaryDirectory()
        self.tmp = Path(self._dir.name)
        # tmp stands in for /tmp, so no test sweeps the real one.
        self.paths = Paths(
            root=self.tmp / "srv", run=self.tmp / "run", tmp=self.tmp / "tmp", preempt=self.tmp / "spot" / "preempt"
        )
        self.paths.ensure()
        self.paths.tmp.mkdir()

    def tearDown(self):
        self._dir.cleanup()


def config(**overrides):
    values = dict(
        slots=2,
        jobs_per_slot=6,
        mem_floor_gb=16,
        timeout_secs=3600,
        sccache_max_gb=100,
        disk_floor_gb=80,
        disk_target_gb=120,
        slot_target_max_gb=25,
        size_check_secs=600,
        maintenance_secs=60,
        tmp_max_age_hours=6,
        backend="cargo",
    )
    values.update(overrides)
    return Config(**values)


class FakeRunner:
    """Records every command. git steps finish at once with 0; any other
    command waits until the test calls finish(name, code), where name is
    the command's last argument."""

    def __init__(self):
        self.calls = []
        self._gates = {}
        self._codes = {}
        self._started = {}

    def _gate(self, name):
        if name not in self._gates:
            self._gates[name] = asyncio.Event()
            self._started[name] = asyncio.Event()
        return self._gates[name]

    async def run(self, argv, *, cwd, env, log, timeout):
        self.calls.append(dict(argv=list(argv), cwd=cwd, env=env, log=log, timeout=timeout))
        if argv[0] == "git":
            return 0
        name = argv[-1]
        gate = self._gate(name)
        self._started[name].set()
        with open(log, "ab") as f:
            f.write(("out " + " ".join(argv) + "\n").encode())
        await gate.wait()
        return self._codes.get(name, 0)

    def finish(self, name, code=0):
        self._codes[name] = code
        self._gate(name).set()

    async def started(self, name):
        self._gate(name)
        await asyncio.wait_for(self._started[name].wait(), 5)

    def commands(self):
        return [c["argv"] for c in self.calls if c["argv"][0] != "git"]

    def git_calls(self):
        return [c["argv"] for c in self.calls if c["argv"][0] == "git"]


class Clock:
    def __init__(self, now=1_000_000.0):
        self.now = now

    def __call__(self):
        return self.now


def drain(queue):
    items = []
    while not queue.empty():
        items.append(queue.get_nowait())
    return items
