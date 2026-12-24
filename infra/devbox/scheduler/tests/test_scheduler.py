"""The scheduler with a fake runner: slots, queue, memory floor, idle
marker, status files, setup steps and cleanup."""

import asyncio
import contextlib
import io
import json
import os
import threading
import time
from unittest import mock

from _support import AsyncTempBox, Clock, FakeRunner, config, drain

from devbox_scheduler.jobs import JobRequest
from devbox_scheduler.server import Scheduler


def req(name, **kw):
    return JobRequest(base=kw.pop("base", "abc123"), argv=kw.pop("argv", ["work", name]), **kw)


class Base(AsyncTempBox):
    def setUp(self):
        super().setUp()
        self.runner = FakeRunner()
        self.mem = 64.0
        self.disk = 500.0
        self.clock = Clock()

    def scheduler(self, **cfg):
        s = Scheduler(
            config(**cfg),
            self.paths,
            self.runner,
            mem_reader=lambda: self.mem,
            disk_reader=lambda _p: self.disk,
            clock=self.clock,
            base_env={"PATH": "/bin"},
            uid=os.lstat(self.paths.tmp).st_uid,
        )
        s.start()
        return s

    def status_file(self, job):
        return json.loads((self.paths.job_dir(job.id) / "status.json").read_text())


class SlotTest(Base):
    async def test_jobs_get_free_slots_and_release_them(self):
        s = self.scheduler(slots=2)
        a, b, c = s.submit(req("a")), s.submit(req("b")), s.submit(req("c"))
        await self.runner.started("a")
        await self.runner.started("b")
        self.assertEqual((a.slot, b.slot, c.slot), (0, 1, None))
        self.assertEqual(c.state, "queued")

        self.runner.finish("a")
        await a.done.wait()
        await self.runner.started("c")
        self.assertEqual(c.slot, 0)

        run_c = [x for x in self.runner.calls if x["argv"] == ["work", "c"]][0]
        self.assertEqual(run_c["cwd"], str(self.paths.slot_src(0)))
        self.assertEqual(run_c["env"]["CARGO_TARGET_DIR"], str(self.paths.slot_target(0)))
        self.assertEqual(run_c["env"]["PATH"], "/bin")

        self.runner.finish("b")
        self.runner.finish("c")
        await c.done.wait()
        self.assertEqual(s.slots.busy(), set())

    async def test_exit_code_and_status_file(self):
        s = self.scheduler()
        a = s.submit(req("a"))
        self.assertEqual(self.status_file(a)["state"], "running")
        self.runner.finish("a", 3)
        await a.done.wait()
        st = self.status_file(a)
        self.assertEqual((st["state"], st["exit_code"]), ("done", 3))
        events = [e["event"] for e in drain(a.events)]
        self.assertEqual(events, ["job", "started", "done"])
        self.assertIn("out work a", (self.paths.job_dir(a.id) / "log").read_text())


class QueueTest(Base):
    async def test_queue_order_and_printed_positions(self):
        s = self.scheduler(slots=1)
        a, b, c = s.submit(req("a")), s.submit(req("b")), s.submit(req("c"))
        self.assertEqual(drain(c.events), [{"event": "job", "id": c.id}, {"event": "queued", "position": 2}])
        self.assertEqual(drain(b.events)[-1], {"event": "queued", "position": 1})

        self.runner.finish("a")
        await a.done.wait()
        await self.runner.started("b")
        self.assertEqual(drain(c.events), [{"event": "queued", "position": 1}])

        self.runner.finish("b")
        await b.done.wait()
        await self.runner.started("c")
        self.assertEqual(drain(c.events), [{"event": "started", "slot": 0}])
        self.assertEqual(self.runner.commands(), [["work", "a"], ["work", "b"], ["work", "c"]])
        self.runner.finish("c")
        await c.done.wait()


class MemoryTest(Base):
    async def test_a_job_waits_for_free_memory(self):
        self.mem = 10.0
        s = self.scheduler(mem_floor_gb=16)
        a = s.submit(req("a"))
        self.assertEqual(a.state, "queued")
        self.assertEqual(drain(a.events)[-1], {"event": "queued", "position": 1})
        s.dispatch()
        self.assertEqual(a.state, "queued")

        self.mem = 20.0
        s.dispatch()
        self.assertEqual(a.state, "running")
        self.runner.finish("a")
        await a.done.wait()

    async def test_the_tick_loop_starts_a_job_once_memory_rises(self):
        self.mem = 1.0
        s = self.scheduler()
        a = s.submit(req("a"))
        loop = asyncio.create_task(s.run_forever(poll=0.01))
        try:
            await asyncio.sleep(0.05)
            self.assertEqual(a.state, "queued")
            self.mem = 100.0
            await self.runner.started("a")
        finally:
            loop.cancel()
        self.runner.finish("a")
        await a.done.wait()


class IdleTest(Base):
    async def test_idle_since_tracks_the_last_job(self):
        idle = self.paths.idle_since
        s = self.scheduler(slots=2)
        self.assertEqual(idle.read_text().strip(), "1000000")

        a = s.submit(req("a"))
        self.assertFalse(idle.exists())
        b = s.submit(req("b"))
        self.runner.finish("a")
        await a.done.wait()
        self.assertFalse(idle.exists(), "one job still runs")

        self.clock.now = 1_000_500.0
        self.runner.finish("b")
        await b.done.wait()
        self.assertEqual(idle.read_text().strip(), "1000500")
        self.assertEqual(s.status()["idle_seconds"], 0)
        self.clock.now += 30
        self.assertEqual(s.status()["idle_seconds"], 30)

    async def test_a_queued_job_keeps_the_box_busy(self):
        self.mem = 0.0
        s = self.scheduler()
        s.submit(req("a"))
        self.assertFalse(self.paths.idle_since.exists())
        self.assertIsNone(s.status()["idle_seconds"])


class StepsTest(Base):
    async def test_bundle_patch_and_backend_reach_the_slot(self):
        s = self.scheduler(slots=1)
        self.paths.incoming.mkdir(parents=True, exist_ok=True)
        bundle = self.paths.incoming / "x.bundle"
        bundle.write_bytes(b"bundle")
        a = s.submit(
            req(
                "a",
                argv=["cargo", "test", "a"],
                backend="justrust",
                bundle_path=str(bundle),
                patch="ZGlmZg==",
                timeout=10,
            )
        )
        await self.runner.started("a")
        job_dir = self.paths.job_dir(a.id)
        self.assertFalse(bundle.exists())
        self.assertEqual((job_dir / "bundle").read_bytes(), b"bundle")
        self.assertEqual((job_dir / "patch").read_bytes(), b"diff")
        git = [" ".join(g) for g in self.runner.git_calls()]
        self.assertTrue(any("bundle unbundle" in g for g in git), git)
        self.assertTrue(any(" apply " in g for g in git), git)
        self.assertTrue(any("fetch" in g and "mirror.git" in g for g in git), git)
        self.assertEqual(self.runner.commands(), [["justrust", "test", "a"]])
        main = [c for c in self.runner.calls if c["argv"][0] == "justrust"][0]
        self.assertLessEqual(main["timeout"], 10)
        self.runner.finish("a")
        await a.done.wait()
        self.assertFalse((job_dir / "bundle").exists())
        self.assertFalse((job_dir / "patch").exists())
        self.assertTrue((job_dir / "log").exists())

    async def test_the_config_backend_is_the_default(self):
        s = self.scheduler(backend="justrust")
        a = s.submit(req("a", argv=["cargo", "build", "a"]))
        await self.runner.started("a")
        self.assertEqual(self.runner.commands(), [["justrust", "build", "a"]])
        self.runner.finish("a")
        await a.done.wait()

    async def test_a_failed_setup_step_is_a_devbox_error(self):
        class Failing(FakeRunner):
            async def run(self, argv, **kw):
                if "checkout" in argv:
                    self.calls.append(dict(argv=list(argv), **kw))
                    return 128
                return await super().run(argv, **kw)

        self.runner = Failing()
        s = self.scheduler()
        a = s.submit(req("a"))
        await asyncio.wait_for(a.done.wait(), 5)
        self.assertEqual(a.exit_code, 125)
        self.assertEqual(self.runner.commands(), [])
        self.assertIn("devbox: setup failed", (self.paths.job_dir(a.id) / "log").read_text())

    async def test_a_timeout_is_reported_in_the_log(self):
        s = self.scheduler()
        a = s.submit(req("a"))
        self.runner.finish("a", 124)
        await a.done.wait()
        self.assertEqual(a.exit_code, 124)
        self.assertIn("devbox: timed out", (self.paths.job_dir(a.id) / "log").read_text())


class ScriptedGit(FakeRunner):
    """Fails the git steps that match `fail` (a predicate on argv), once per
    entry in `failures`, writing `output` to the job log like git would."""

    def __init__(self, fail, failures=1, output=""):
        super().__init__()
        self.fail = fail
        self.failures = failures
        self.output = output

    async def run(self, argv, **kw):
        if argv[0] == "git" and self.failures and self.fail(argv):
            self.failures -= 1
            self.calls.append(dict(argv=list(argv), **kw))
            with open(kw["log"], "ab") as f:
                f.write(self.output.encode())
            return 128
        return await super().run(argv, **kw)


def mirror_fetch(argv):
    return "fetch" in argv and argv[-1] == "origin"


class HealTest(Base):
    def broken_mirror(self):
        empty = self.paths.mirror / "objects" / "1b" / "ab"
        empty.parent.mkdir(parents=True)
        empty.write_bytes(b"")
        ref = self.paths.mirror / "refs" / "pull" / "895" / "merge"
        ref.parent.mkdir(parents=True)
        ref.write_bytes(b"")
        good = self.paths.mirror / "HEAD"
        good.write_text("ref: refs/heads/main\n")
        return empty, ref

    async def run_job(self, s, name="a"):
        a = s.submit(req(name))
        await self.runner.started(name)
        self.runner.finish(name)
        await asyncio.wait_for(a.done.wait(), 5)
        return a, (self.paths.job_dir(a.id) / "log").read_text()

    async def test_a_failed_fetch_removes_empty_files_and_retries(self):
        self.runner = ScriptedGit(mirror_fetch, output="error: object file ./objects/1b/ab is empty\n")
        empty, ref = self.broken_mirror()
        s = self.scheduler()
        err = io.StringIO()
        with contextlib.redirect_stderr(err):
            a, log = await self.run_job(s)
        self.assertEqual(a.exit_code, 0)
        self.assertFalse(empty.exists())
        self.assertFalse(ref.exists())
        self.assertTrue((self.paths.mirror / "HEAD").exists())
        fetches = [g for g in self.runner.git_calls() if mirror_fetch(g)]
        self.assertEqual(len(fetches), 2)
        self.assertFalse(any("--mirror" in g for g in self.runner.git_calls()))
        self.assertIn(f"devbox: heal: removed {empty}", log)
        self.assertIn("retrying the mirror fetch", log)
        self.assertIn("heal: retrying the mirror fetch", err.getvalue())

    async def test_a_second_failure_clones_the_mirror_again(self):
        self.runner = ScriptedGit(mirror_fetch, failures=2)
        self.broken_mirror()
        s = self.scheduler()
        with contextlib.redirect_stderr(io.StringIO()):
            a, log = await self.run_job(s)
        self.assertEqual(a.exit_code, 0)
        clones = [g for g in self.runner.git_calls() if "--mirror" in g]
        self.assertEqual(len(clones), 1)
        self.assertEqual(clones[0][-1], str(self.paths.mirror))
        aside = self.paths.root / "mirror.git.broken"
        self.assertTrue((aside / "HEAD").exists())
        self.assertIn("cloning it again", log)

    async def test_a_failed_clone_puts_the_old_mirror_back(self):
        self.runner = ScriptedGit(lambda g: mirror_fetch(g) or "--mirror" in g, failures=3)
        self.broken_mirror()
        s = self.scheduler()
        with contextlib.redirect_stderr(io.StringIO()):
            a = s.submit(req("a"))
            await asyncio.wait_for(a.done.wait(), 5)
        self.assertEqual(a.exit_code, 125)
        self.assertTrue((self.paths.mirror / "HEAD").exists())
        self.assertFalse((self.paths.root / "mirror.git.broken").exists())
        self.assertEqual(self.runner.commands(), [])

    async def test_a_missing_mirror_is_not_healed(self):
        self.runner = ScriptedGit(lambda g: "--mirror" in g)
        s = self.scheduler()
        a = s.submit(req("a"))
        await asyncio.wait_for(a.done.wait(), 5)
        self.assertEqual(a.exit_code, 125)
        self.assertEqual(len(self.runner.git_calls()), 1)

    async def test_a_broken_slot_checkout_is_cloned_again(self):
        src = self.paths.slot_src(0)
        (src / ".git").mkdir(parents=True)
        (src / "stale").write_text("x")
        target = self.paths.slot_target(0)
        target.mkdir(parents=True)
        (target / "keep").write_text("build")
        self.paths.mirror.mkdir()
        self.runner = ScriptedGit(
            lambda g: g[:3] == ["git", "-C", str(src)] and "checkout" in g,
            output="fatal: bad object refs/heads/main\n",
        )
        s = self.scheduler(slots=1)
        with contextlib.redirect_stderr(io.StringIO()):
            a, log = await self.run_job(s)
        self.assertEqual(a.exit_code, 0)
        self.assertFalse((src / "stale").exists())
        self.assertEqual((target / "keep").read_text(), "build")
        git = self.runner.git_calls()
        self.assertTrue(any(g[:2] == ["git", "clone"] and g[-1] == str(src) for g in git), git)
        self.assertEqual(sum("checkout" in g for g in git), 2)
        self.assertIn("slot 0 checkout looks broken", log)

    async def test_a_bad_base_does_not_reclone_the_slot(self):
        src = self.paths.slot_src(0)
        (src / ".git").mkdir(parents=True)
        self.paths.mirror.mkdir()
        self.runner = ScriptedGit(
            lambda g: "checkout" in g, output="error: pathspec 'nope' did not match any file(s) known to git\n"
        )
        s = self.scheduler(slots=1)
        a = s.submit(req("a"))
        await asyncio.wait_for(a.done.wait(), 5)
        self.assertEqual(a.exit_code, 125)
        self.assertTrue((src / ".git").exists())
        self.assertNotIn("heal", (self.paths.job_dir(a.id) / "log").read_text())


class RecoveryAndCleanupTest(Base):
    async def test_jobs_left_running_by_a_restart_are_closed(self):
        old = self.paths.job_dir("old-1")
        old.mkdir(parents=True)
        (old / "status.json").write_text(json.dumps({"id": "old-1", "state": "running"}))
        self.scheduler()
        st = json.loads((old / "status.json").read_text())
        # Its process died with the box or the scheduler: the client
        # re-submits it, as after a Spot eviction.
        self.assertEqual((st["state"], st["exit_code"], st["evicted"]), ("done", 75, True))
        self.assertIn("re-submits", st["error"])

    async def test_low_disk_removes_idle_targets_before_a_job_starts(self):
        target = self.paths.slot_target(1)
        target.mkdir(parents=True)
        os.utime(target, (1, 1))
        self.disk = 10.0
        s = self.scheduler(slots=2)
        a = s.submit(req("a"))
        await self.runner.started("a")
        self.assertFalse(target.exists())
        self.runner.finish("a")
        await a.done.wait()

    async def test_disk_cleanup_runs_off_the_event_loop(self):
        target = self.paths.slot_target(1)
        target.mkdir(parents=True)
        gate = threading.Event()
        main = threading.current_thread()

        def disk(_p):
            if threading.current_thread() is not main:
                gate.wait(5)  # a slow rmtree, off the loop
            return 10.0

        s = Scheduler(
            config(slots=2),
            self.paths,
            self.runner,
            mem_reader=lambda: self.mem,
            disk_reader=disk,
            clock=self.clock,
            base_env={"PATH": "/bin"},
        )
        s.start()
        a = s.submit(req("a"))
        await asyncio.sleep(0.05)
        # The loop still answers while cleanup runs, and no job starts yet.
        self.assertEqual(s.status()["queue"], [a.id])
        self.assertEqual(a.state, "queued")
        gate.set()
        await self.runner.started("a")
        self.assertFalse(target.exists())
        self.runner.finish("a")
        await a.done.wait()

    async def test_a_full_disk_while_finishing_still_frees_the_slot(self):
        from unittest import mock

        from devbox_scheduler import server

        s = self.scheduler(slots=1)
        a, b = s.submit(req("a")), s.submit(req("b"))
        await self.runner.started("a")
        real = server.write_json

        def full(path, data):
            if data.get("state") == "done":
                raise OSError(28, "No space left on device")
            return real(path, data)

        with mock.patch.object(server, "write_json", full), mock.patch.object(
            type(a), "append_log", side_effect=OSError(28, "No space left on device")
        ):
            self.runner.finish("a", 0)
            await a.done.wait()
        # The slot came back, so the queued job starts.
        await self.runner.started("b")
        self.assertEqual(b.slot, 0)
        self.runner.finish("b")
        await b.done.wait()
        self.assertEqual(s.slots.busy(), set())

    async def test_old_finished_job_dirs_are_pruned(self):
        old = self.paths.job_dir("old-1")
        old.mkdir(parents=True)
        (old / "status.json").write_text(json.dumps({"id": "old-1", "state": "done", "exit_code": 0}))
        (old / "bundle").write_bytes(b"b")
        week = 7 * 24 * 3600
        os.utime(old / "status.json", (self.clock.now - week - 1,) * 2)
        s = self.scheduler(slots=1)
        self.assertFalse(old.exists())

        a = s.submit(req("a"))
        self.runner.finish("a")
        await a.done.wait()
        self.assertTrue(self.paths.job_dir(a.id).exists())
        os.utime(self.paths.job_dir(a.id) / "status.json", (self.clock.now - week - 1,) * 2)
        b = s.submit(req("b"))
        self.runner.finish("b")
        await b.done.wait()
        self.assertFalse(self.paths.job_dir(a.id).exists())
        self.assertNotIn(a.id, s.jobs)
        self.assertTrue(self.paths.job_dir(b.id).exists())

    async def test_status_lists_slots_queue_and_memory(self):
        self.mem = 0.0
        s = self.scheduler(slots=2)
        a = s.submit(req("a"))
        st = s.status()
        self.assertEqual(
            st["slots"], [{"slot": 0, "job": None, "state": "idle"}, {"slot": 1, "job": None, "state": "idle"}]
        )
        self.assertEqual(st["queue"], [a.id])
        self.assertEqual(st["free_mem_gb"], 0.0)
        self.assertEqual(st["free_disk_gb"], 500.0)
        self.assertEqual(st["mem_floor_gb"], 16)


class DiskMaintenanceTest(Base):
    """Periodic maintenance: watermarks, the size cap, the temp sweep and
    emergencies, whether the queue is empty or every slot is busy."""

    def setUp(self):
        super().setUp()
        self.clock.now = time.time()  # the temp sweep compares real mtimes
        self.per_target = 0.0
        self.base = 500.0
        self.made = set()

    def scheduler(self, **cfg):
        # A floor of 30 makes the emergency line 10 GB, as on the box.
        cfg = dict(dict(disk_floor_gb=30, disk_target_gb=60), **cfg)
        s = super().scheduler(**cfg)
        s.disk_reader = self.free  # free disk grows as targets go
        return s

    def free(self, _p=None):
        present = sum(1 for n in self.made if self.paths.slot_target(n).exists())
        return self.base + (len(self.made) - present) * self.per_target

    def make_targets(self, *slots):
        self.made.update(slots)
        for n in slots:
            target = self.paths.slot_target(n)
            target.mkdir(parents=True, exist_ok=True)
            os.utime(target, (100 + n, 100 + n))

    def exists(self, *slots):
        return [n for n in slots if self.paths.slot_target(n).exists()]

    def old_tmp(self, name, hours=7):
        entry = self.paths.tmp / name
        entry.mkdir()
        t = time.time() - hours * 3600
        os.utime(entry, (t, t))
        return entry

    async def maintain(self, s):
        with contextlib.redirect_stderr(io.StringIO()) as err:
            task = s.maintain()
            self.assertIsNotNone(task)
            await task
        return err.getvalue()

    async def test_maintenance_cleans_with_an_empty_queue_and_stops_at_the_target(self):
        # 8 targets of 10 GB with 12 GB free: under the 30 floor. The target
        # (60) needs five removals; stopping at the floor would take two.
        self.make_targets(*range(8))
        self.base, self.per_target = 12.0, 10.0
        s = self.scheduler(slots=8)
        loop = asyncio.create_task(s.run_forever(poll=0.01))
        try:
            with contextlib.redirect_stderr(io.StringIO()):
                for _ in range(200):
                    await asyncio.sleep(0.01)
                    if s.last_cleanup:
                        break
        finally:
            loop.cancel()
        self.assertEqual(self.exists(*range(8)), [5, 6, 7])
        self.assertEqual(s.last_cleanup["reason"], "low disk")
        self.assertEqual(s.last_cleanup["freed_gb"], 50.0)

    async def test_maintenance_runs_every_maintenance_secs(self):
        s = self.scheduler()
        with mock.patch.object(s, "maintain", wraps=s.maintain) as maintain:
            loop = asyncio.create_task(s.run_forever(poll=0.01))
            try:
                await asyncio.sleep(0.1)
                self.assertEqual(maintain.call_count, 1)
                self.clock.now += 60
                await asyncio.sleep(0.1)
                self.assertEqual(maintain.call_count, 2)
            finally:
                loop.cancel()

    async def test_with_every_slot_busy_maintenance_touches_nothing(self):
        self.make_targets(0, 1)
        s = self.scheduler(slots=2)
        a, b = s.submit(req("a")), s.submit(req("b"))
        await self.runner.started("a")
        await self.runner.started("b")
        self.base = 15.0
        await self.maintain(s)
        self.assertEqual(self.exists(0, 1), [0, 1])
        # The pass is recorded, so status says it could free nothing.
        last = s.last_cleanup
        self.assertEqual((last["reason"], last["removed"], last["freed_gb"]), ("low disk", [], 0.0))
        self.runner.finish("a")
        self.runner.finish("b")
        await a.done.wait()
        await b.done.wait()

    async def test_with_some_slots_busy_only_idle_ones_are_cleaned(self):
        self.make_targets(0, 1, 2)
        s = self.scheduler(slots=3)
        a = s.submit(req("a"))  # takes slot 0
        await self.runner.started("a")
        self.base = 15.0
        await self.maintain(s)
        self.assertEqual(self.exists(0, 1, 2), [0])
        self.runner.finish("a")
        await a.done.wait()

    async def test_the_size_cap_removes_an_oversized_idle_target_only_when_due(self):
        self.make_targets(0, 1)
        sizes = {"0": 30 * 1024**3, "1": 1024**3}

        def sizer(path):
            return sizes[path.parent.name]

        s = self.scheduler(slots=2)
        with mock.patch("devbox_scheduler.cleanup.dir_size_bytes", sizer):
            await self.maintain(s)  # never checked yet, so due
            self.assertEqual(self.exists(0, 1), [1])
            self.assertEqual(s.last_cleanup["reason"], "size cap")
            sizes["1"] = 30 * 1024**3
            self.clock.now += 60
            await self.maintain(s)  # 60 s later: not due
            self.assertEqual(self.exists(0, 1), [1])
            self.clock.now += 600
            await self.maintain(s)
            self.assertEqual(self.exists(0, 1), [])

    async def test_the_temp_sweep_runs_at_most_every_30_minutes(self):
        self.old_tmp("um")
        s = self.scheduler()
        await self.maintain(s)
        self.assertEqual(list(self.paths.tmp.iterdir()), [])
        self.old_tmp("rb-1")
        self.clock.now += 60
        await self.maintain(s)
        self.assertEqual([p.name for p in self.paths.tmp.iterdir()], ["rb-1"])
        self.clock.now += 1800
        await self.maintain(s)
        self.assertEqual(list(self.paths.tmp.iterdir()), [])

    async def test_an_emergency_clears_every_idle_target_and_old_temp_but_no_job(self):
        self.make_targets(0, 1, 2, 3)
        self.old_tmp("um")
        s = self.scheduler(slots=4)
        await self.maintain(s)  # uses up the temp sweep's 30 minutes
        self.old_tmp("flake-1")
        a = s.submit(req("a"))  # slot 0
        await self.runner.started("a")
        self.base, self.per_target = 5.0, 100.0  # under 30 / 3; one removal reaches the target
        self.clock.now += 60
        err = await self.maintain(s)
        self.assertIn("EMERGENCY", err)
        self.assertEqual(self.exists(0, 1, 2, 3), [0], "every idle target went, LRU or not")
        self.assertEqual(list(self.paths.tmp.iterdir()), [], "temp swept before its 30 minutes")
        self.assertEqual(a.state, "running")
        self.assertEqual(s.last_cleanup["reason"], "emergency")
        self.runner.finish("a")
        await a.done.wait()
        self.assertEqual(a.exit_code, 0)

    async def test_a_finished_job_on_low_disk_starts_a_cleanup(self):
        self.make_targets(0, 1)
        s = self.scheduler(slots=2)
        a = s.submit(req("a"))
        await self.runner.started("a")
        self.base = 15.0
        with contextlib.redirect_stderr(io.StringIO()) as err:
            self.runner.finish("a")
            await a.done.wait()
            self.assertIsNotNone(s._cleanup_task)
            await s._cleanup_task
            await s.wait_for_trash()
        self.assertEqual(self.exists(0, 1), [])
        # The idle slot goes by the watermarks; the slot that just freed up
        # is cleaned on its own before it can take a job.
        self.assertIn("devbox-scheduler: cleanup (low disk): removed slot 1 target", err.getvalue())
        self.assertIn("devbox-scheduler: slot 0 cleaned (low disk)", err.getvalue())

    async def test_status_shows_the_last_cleanup(self):
        self.make_targets(1)
        self.base = 15.0
        s = self.scheduler(slots=2)
        self.assertIsNone(s.status()["last_cleanup"])
        await self.maintain(s)
        st = s.status()
        self.assertEqual(st["disk_floor_gb"], 30)
        self.assertEqual(st["disk_target_gb"], 60)
        last = st["last_cleanup"]
        self.assertEqual(last["removed"], ["slot 1 target"])
        self.assertEqual(last["reason"], "low disk")
        self.assertEqual(last["at"], int(self.clock.now))
        self.assertIsInstance(last["freed_gb"], float)
        json.dumps(st)

    async def test_cleanups_never_overlap_and_hold_back_jobs(self):
        self.make_targets(1)
        gate = threading.Event()
        main = threading.current_thread()
        calls = []

        def free(_p=None):
            if threading.current_thread() is not main:
                calls.append(1)
                gate.wait(5)
            return 15.0

        s = self.scheduler(slots=2)
        s.disk_reader = free
        first = s.maintain()
        self.assertIsNotNone(first)
        await asyncio.sleep(0.05)
        self.assertIsNone(s.maintain(), "a second cleanup does not start")
        a = s.submit(req("a"))
        self.assertEqual(a.state, "queued", "no job starts mid-cleanup")
        gate.set()
        with contextlib.redirect_stderr(io.StringIO()):
            await first
        await self.runner.started("a")
        self.runner.finish("a")
        await a.done.wait()


class EvictionTest(Base):
    """Spot eviction: root's watcher writes paths.preempt (spot.nix)."""

    def preempt(self, not_before="Tue, 24 Dec 2026 10:00:30 GMT"):
        self.paths.preempt.parent.mkdir(parents=True, exist_ok=True)
        self.paths.preempt.write_text(json.dumps({"event_id": "e-1", "not_before": not_before}))

    async def test_no_marker_no_eviction(self):
        s = self.scheduler()
        s.check_eviction()
        self.assertIsNone(s.evicting)
        self.assertIsNone(s.status()["evicting"])

    async def test_running_and_queued_jobs_end_evicted_and_nothing_new_starts(self):
        s = self.scheduler(slots=1)
        a, b = s.submit(req("a")), s.submit(req("b"))
        await self.runner.started("a")
        self.preempt()
        s.check_eviction()

        self.assertEqual(s.status()["evicting"], {"not_before": "Tue, 24 Dec 2026 10:00:30 GMT", "event_id": "e-1"})
        # The queued job ends at once and its client hears about it.
        self.assertTrue(b.done.is_set())
        self.assertEqual(len(s.queue), 0)
        events = drain(b.events)
        self.assertIn({"event": "done", "exit_code": 75}, events)
        for job in (a, b):
            st = self.status_file(job)
            self.assertEqual((st["state"], st["exit_code"], st.get("evicted")), ("done", 75, True))
            self.assertIn("evicting", (self.paths.job_dir(job.id) / "log").read_text())

        # New jobs are refused, with no job dir left behind.
        before = set(os.listdir(self.paths.jobs))
        with self.assertRaises(Exception) as caught:
            s.submit(req("c"))
        self.assertEqual(type(caught.exception).__name__, "Evicting")
        self.assertEqual(set(os.listdir(self.paths.jobs)), before)

        # The running job's process ends (or dies with the VM); it stays evicted.
        self.runner.finish("a", 0)
        await a.done.wait()
        self.assertEqual(self.status_file(a)["exit_code"], 75)
        s.dispatch()
        self.assertEqual(s.slots.busy(), set())

    async def test_eviction_happens_once_and_a_cancelled_one_takes_jobs_again(self):
        s = self.scheduler(slots=1)
        self.preempt()
        s.check_eviction()
        first = dict(s.evicting)
        self.preempt(not_before="later")
        s.check_eviction()
        self.assertEqual(s.evicting, first)

        self.paths.preempt.unlink()
        s.check_eviction()
        self.assertIsNone(s.evicting)
        c = s.submit(req("c"))
        await self.runner.started("c")
        self.runner.finish("c", 4)
        await c.done.wait()
        self.assertEqual(self.status_file(c)["exit_code"], 4)
        self.assertNotIn("evicted", self.status_file(c))

    async def test_an_unreadable_marker_still_evicts(self):
        s = self.scheduler()
        self.paths.preempt.parent.mkdir(parents=True)
        self.paths.preempt.write_text("not json")
        s.check_eviction()
        self.assertEqual(s.evicting, {"not_before": None, "event_id": None})

    async def test_the_tick_loop_checks_for_an_eviction(self):
        s = self.scheduler()
        self.preempt()
        task = asyncio.create_task(s.run_forever(poll=0.01))
        try:
            for _ in range(200):
                if s.evicting:
                    break
                await asyncio.sleep(0.01)
        finally:
            task.cancel()
            with contextlib.suppress(asyncio.CancelledError):
                await task
        self.assertIsNotNone(s.evicting)

    async def test_an_evicted_box_counts_idle_once_its_jobs_are_gone(self):
        s = self.scheduler(slots=1)
        s.submit(req("a"))
        s.submit(req("b"))
        await self.runner.started("a")
        self.preempt()
        s.check_eviction()
        # The running job still holds its slot until its process ends.
        self.assertFalse(self.paths.idle_since.exists())
        self.runner.finish("a")
        await asyncio.sleep(0)
        for _ in range(100):
            if self.paths.idle_since.exists():
                break
            await asyncio.sleep(0.01)
        self.assertTrue(self.paths.idle_since.exists())
