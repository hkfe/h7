"""The scheduler with a fake runner: slots, queue, memory floor, idle
marker, status files, setup steps and cleanup."""

import asyncio
import json
import os
import threading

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


class RecoveryAndCleanupTest(Base):
    async def test_jobs_left_running_by_a_restart_are_closed(self):
        old = self.paths.job_dir("old-1")
        old.mkdir(parents=True)
        (old / "status.json").write_text(json.dumps({"id": "old-1", "state": "running"}))
        self.scheduler()
        st = json.loads((old / "status.json").read_text())
        self.assertEqual((st["state"], st["exit_code"]), ("done", 125))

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
        self.assertEqual(st["slots"], [{"slot": 0, "job": None}, {"slot": 1, "job": None}])
        self.assertEqual(st["queue"], [a.id])
        self.assertEqual(st["free_mem_gb"], 0.0)
        self.assertEqual(st["free_disk_gb"], 500.0)
        self.assertEqual(st["mem_floor_gb"], 16)
