"""Slot cleaning: a slot whose target dir is too big, or that frees up while
the disk is low, or that an admin asked for, takes no new job until its
target dir is moved aside. Running jobs are never touched."""

import asyncio
import contextlib
import io
import threading
from unittest import mock

from test_scheduler import Base, req

from devbox_scheduler import server
from devbox_scheduler.cleanup import GB


def write_target(paths, n, size=4096):
    target = paths.slot_target(n)
    (target / "debug").mkdir(parents=True, exist_ok=True)
    (target / "debug" / "blob").write_bytes(b"x" * size)
    return target


class Gate:
    """Holds move_target_aside in its worker thread until opened."""

    def __init__(self):
        self.entered = threading.Event()
        self.open = threading.Event()
        self.real = server.move_target_aside

    def __call__(self, *args, **kwargs):
        self.entered.set()
        self.open.wait(5)
        return self.real(*args, **kwargs)

    async def wait_entered(self):
        await asyncio.to_thread(self.entered.wait, 5)


class SlotCleaningTest(Base):
    def scheduler(self, **cfg):
        s = super().scheduler(**cfg)
        self.addAsyncCleanup(s.wait_for_trash)
        return s

    async def settle(self, s):
        """Waits for slot cleanings and background deletes to finish."""
        with contextlib.redirect_stderr(io.StringIO()) as err:
            await s.wait_for_trash()
        return err.getvalue()

    def states(self, s):
        return [x["state"] for x in s.status()["slots"]]

    async def test_an_oversized_busy_slot_is_cleaned_between_jobs(self):
        s = self.scheduler(slots=1)
        a, b = s.submit(req("a")), s.submit(req("b"))
        await self.runner.started("a")
        target = write_target(self.paths, 0)
        with mock.patch("devbox_scheduler.cleanup.dir_size_bytes", lambda _p: 30 * GB):
            with contextlib.redirect_stderr(io.StringIO()):
                await s.maintain()
        # The size check only marks it: the running job is left alone.
        self.assertEqual(self.states(s), ["clean-pending"])
        self.assertEqual(s.status()["slots"][0]["clean_reason"], "size cap")
        self.assertTrue(target.exists())
        self.assertEqual(a.state, "running")

        gate = Gate()
        with mock.patch.object(server, "move_target_aside", gate):
            self.runner.finish("a")
            await a.done.wait()
            await gate.wait_entered()
            self.assertEqual(self.states(s), ["cleaning"])
            self.assertEqual(b.state, "queued", "no job starts in a cleaning slot")
            self.assertEqual(s.status()["slots"][0]["freeing_bytes"], 30 * GB)
            gate.open.set()
            await self.runner.started("b")
        self.assertEqual(b.slot, 0)
        self.assertFalse(target.exists())
        self.assertEqual(self.states(s), ["busy"])
        self.runner.finish("b")
        await b.done.wait()
        await self.settle(s)
        self.assertEqual(list(self.paths.trash.iterdir()), [])
        self.assertEqual(s.status()["cleanings"][0]["slot"], 0)
        self.assertEqual(s.status()["cleanings"][0]["reason"], "size cap")

    async def test_a_small_target_with_enough_disk_is_kept(self):
        s = self.scheduler(slots=1)
        a, b = s.submit(req("a")), s.submit(req("b"))
        await self.runner.started("a")
        target = write_target(self.paths, 0)
        self.runner.finish("a")
        await a.done.wait()
        await self.runner.started("b")
        self.assertTrue(target.exists())
        self.assertEqual(s.status()["cleanings"], [])
        self.runner.finish("b")
        await b.done.wait()

    async def test_low_disk_cleans_a_slot_as_it_frees_up_on_a_full_box(self):
        # Two slots, both busy, a long queue: no slot is ever idle.
        s = self.scheduler(slots=2, disk_floor_gb=30, disk_target_gb=60)
        jobs = [s.submit(req(name)) for name in "abcd"]
        await self.runner.started("a")
        await self.runner.started("b")
        target = write_target(self.paths, 0, size=8192)
        self.disk = 15.0  # under the floor, not an emergency
        with contextlib.redirect_stderr(io.StringIO()):
            self.runner.finish("a")
            await jobs[0].done.wait()
            await self.runner.started("c")
        self.assertEqual(jobs[2].slot, 0)
        self.assertFalse(target.exists(), "slot 0's target went before job c took the slot")
        self.assertEqual(jobs[1].state, "running", "the other job was not touched")
        await self.settle(s)
        done = s.status()["cleanings"][0]
        self.assertEqual((done["slot"], done["reason"]), (0, "low disk"))
        self.assertGreater(done["freed_bytes"], 0)
        for name in "bcd":
            self.runner.finish(name)
        for job in jobs:
            await job.done.wait()

    async def test_low_disk_on_a_full_box_marks_the_largest_slot(self):
        s = self.scheduler(slots=3, disk_floor_gb=30, disk_target_gb=60)
        jobs = [s.submit(req(name)) for name in "abc"]
        for name in "abc":
            await self.runner.started(name)
        for n in range(3):
            write_target(self.paths, n)
        sizes = {"0": 5 * GB, "1": 20 * GB, "2": 10 * GB}
        self.disk = 15.0
        with mock.patch("devbox_scheduler.cleanup.dir_size_bytes", lambda p: sizes[p.parent.name]):
            with contextlib.redirect_stderr(io.StringIO()):
                await s.maintain()
        self.assertEqual(self.states(s), ["busy", "clean-pending", "busy"])
        self.assertEqual(s.status()["slots"][1]["clean_reason"], "low disk")
        last = s.last_cleanup
        self.assertEqual((last["reason"], last["removed"], last["freed_gb"]), ("low disk", [], 0.0))
        self.assertEqual(last["pending"], [1])
        for name in "abc":
            self.runner.finish(name)
        for job in jobs:
            await job.done.wait()

    async def test_an_emergency_with_every_slot_busy_says_what_it_freed(self):
        s = self.scheduler(slots=1, disk_floor_gb=30, disk_target_gb=60)
        a = s.submit(req("a"))
        await self.runner.started("a")
        self.disk = 5.0
        with contextlib.redirect_stderr(io.StringIO()) as err:
            await s.maintain()
        self.assertIn("EMERGENCY", err.getvalue())
        self.assertIn("freed 0.0 GB", err.getvalue())
        self.assertIn("no slot was idle", err.getvalue())
        self.assertEqual(s.last_cleanup["reason"], "emergency")
        self.assertEqual(s.last_cleanup["freed_gb"], 0.0)
        self.assertEqual(a.state, "running")
        self.runner.finish("a")
        await a.done.wait()

    async def test_a_manual_clean_waits_for_the_running_job(self):
        s = self.scheduler(slots=1)
        a, b = s.submit(req("a")), s.submit(req("b"))
        await self.runner.started("a")
        target = write_target(self.paths, 0)
        self.assertEqual(s.request_clean(0), "clean-pending")
        self.assertEqual(self.states(s), ["clean-pending"])
        self.assertEqual(s.status()["slots"][0]["clean_reason"], "requested")
        self.assertEqual(s.status()["slots"][0]["job"], a.id)
        await asyncio.sleep(0.05)
        self.assertEqual(a.state, "running", "a manual clean never kills a job")
        self.assertTrue(target.exists())
        with contextlib.redirect_stderr(io.StringIO()):
            self.runner.finish("a")
            await a.done.wait()
            await self.runner.started("b")
        self.assertFalse(target.exists())
        self.assertEqual(self.states(s), ["busy"])
        self.runner.finish("b")
        await b.done.wait()
        await self.settle(s)
        self.assertEqual(s.status()["cleanings"][-1]["reason"], "requested")

    async def test_a_manual_clean_of_an_idle_slot_runs_now(self):
        s = self.scheduler(slots=2)
        target = write_target(self.paths, 1)
        gate = Gate()
        with mock.patch.object(server, "move_target_aside", gate):
            self.assertEqual(s.request_clean(1), "cleaning")
            await gate.wait_entered()
            self.assertEqual(self.states(s), ["idle", "cleaning"])
            self.assertEqual(s.request_clean(1), "cleaning", "asking twice is fine")
            a, b = s.submit(req("a")), s.submit(req("b"))
            await self.runner.started("a")
            self.assertEqual((a.slot, b.state), (0, "queued"), "the cleaning slot gets no job")
            gate.open.set()
            await self.runner.started("b")
        self.assertEqual(b.slot, 1)
        self.assertFalse(target.exists())
        self.runner.finish("a")
        self.runner.finish("b")
        await a.done.wait()
        await b.done.wait()
        await self.settle(s)

    async def test_a_bad_slot_is_refused(self):
        s = self.scheduler(slots=2)
        for bad in (-1, 2, "1", None, True):
            with self.assertRaises(ValueError):
                s.request_clean(bad)

    async def test_status_shows_the_bytes_being_freed(self):
        s = self.scheduler(slots=1)
        write_target(self.paths, 0, size=8192)
        started, release = threading.Event(), threading.Event()

        def slow_remover(path, progress):
            progress[0] = 4096
            started.set()
            release.wait(5)
            return 8192

        s.remover = slow_remover
        with mock.patch("devbox_scheduler.server.dir_size_bytes", lambda _p: 8192):
            s.request_clean(0)
            await asyncio.to_thread(started.wait, 5)
        st = s.status()
        self.assertEqual(st["slots"][0]["state"], "idle", "the slot is back before the delete ends")
        self.assertEqual(st["trash"], [{"slot": 0, "since": int(self.clock.now), "bytes": 8192, "freed_bytes": 4096}])
        release.set()
        await self.settle(s)
        self.assertEqual(s.status()["trash"], [])
        self.assertEqual(s.status()["cleanings"][-1]["freed_bytes"], 8192)

    async def test_old_status_fields_stay(self):
        s = self.scheduler(slots=2)
        a = s.submit(req("a"))
        await self.runner.started("a")
        slots = s.status()["slots"]
        self.assertEqual([(x["slot"], x["job"]) for x in slots], [(0, a.id), (1, None)])
        self.assertEqual([x["state"] for x in slots], ["busy", "idle"])
        self.runner.finish("a")
        await a.done.wait()

    async def test_maintenance_deletes_trash_left_by_a_restart(self):
        self.paths.trash.mkdir(parents=True, exist_ok=True)
        left = self.paths.trash / "slot3-1-abcdef"
        (left / "x").mkdir(parents=True)
        (left / "x" / "f").write_bytes(b"y" * 100)
        s = self.scheduler(slots=1)
        with contextlib.redirect_stderr(io.StringIO()):
            await s.maintain()
        await self.settle(s)
        self.assertFalse(left.exists())
