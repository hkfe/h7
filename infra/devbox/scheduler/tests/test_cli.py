"""`devbox-job`: argument parsing, attach replay and follow, and (on
POSIX) run and status over the scheduler socket with a fake runner."""

import asyncio
import contextlib
import io
import json
import unittest
from unittest import mock

from _support import POSIX, AsyncTempBox, FakeRunner, TempBox, config

from devbox_scheduler import cli
from devbox_scheduler.jobs import JobRequest
from devbox_scheduler.server import Scheduler, serve


def write_status(paths, job_id, **fields):
    d = paths.job_dir(job_id)
    d.mkdir(parents=True, exist_ok=True)
    (d / "status.json").write_text(json.dumps(dict(id=job_id, **fields)))


class ParseTest(unittest.TestCase):
    def test_run_takes_the_command_after_the_dashes(self):
        a = cli.parse(["run", "--base", "abc", "--backend", "justrust", "--timeout", "60", "--", "cargo", "test", "--", "-q"])
        self.assertEqual(a.base, "abc")
        self.assertEqual(a.backend, "justrust")
        self.assertEqual(a.timeout, 60)
        self.assertFalse(a.bundle_stdin)
        self.assertEqual(a.command, ["cargo", "test", "--", "-q"])

    def test_clean_takes_a_slot_number(self):
        self.assertEqual(cli.parse(["clean", "3"]).slot, 3)
        with contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
            cli.parse(["clean", "x"])

    def test_run_needs_a_command(self):
        with self.assertRaises(SystemExit):
            cli.parse(["run", "--base", "abc", "--"])

    def test_usage_errors_exit_125(self):
        bad = [
            ["run", "--base", "x", "--timeout", "abc", "--", "true"],
            ["run", "--base", "abc", "--"],
            ["run", "--", "true"],
            ["frobnicate"],
            [],
        ]
        for argv in bad:
            with contextlib.redirect_stderr(io.StringIO()):
                self.assertEqual(cli.main(argv, stdout=io.BytesIO(), env={}), 125, argv)

    def test_help_exits_0(self):
        with contextlib.redirect_stdout(io.StringIO()):
            self.assertEqual(cli.main(["--help"], stdout=io.BytesIO(), env={}), 0)


class AttachTest(TempBox):
    def env(self):
        return {"DEVBOX_ROOT": str(self.paths.root), "DEVBOX_RUN": str(self.paths.run)}

    def test_attach_replays_a_finished_job(self):
        write_status(self.paths, "j-1", state="done", exit_code=7)
        (self.paths.job_dir("j-1") / "log").write_bytes(b"line one\nline \xff two\n")
        out = io.BytesIO()
        code = cli.main(["attach", "j-1"], stdout=out, env=self.env())
        self.assertEqual(code, 7)
        self.assertEqual(out.getvalue(), b"line one\nline \xff two\n")

    def test_attach_follows_a_running_job_to_the_end(self):
        write_status(self.paths, "j-2", state="running")
        log = self.paths.job_dir("j-2") / "log"
        log.write_bytes(b"start\n")
        steps = iter([b"middle\n", b"end\n"])

        def sleep(_s):
            chunk = next(steps, None)
            if chunk is None:
                write_status(self.paths, "j-2", state="done", exit_code=0)
            else:
                with open(log, "ab") as f:
                    f.write(chunk)

        out = io.BytesIO()
        code = cli.follow(self.paths, "j-2", out, sleep=sleep)
        self.assertEqual(code, 0)
        self.assertEqual(out.getvalue(), b"start\nmiddle\nend\n")

    def test_attach_to_an_evicted_job_ends_with_the_eviction_line_and_75(self):
        write_status(self.paths, "j-3", state="done", exit_code=75, evicted=True)
        (self.paths.job_dir("j-3") / "log").write_bytes(b"compiling\n")
        out = io.BytesIO()
        code = cli.main(["attach", "j-3"], stdout=out, env=self.env())
        self.assertEqual(code, 75)
        self.assertEqual(out.getvalue(), b"compiling\ndevbox: evicted\n")

    def test_a_command_exiting_75_has_no_eviction_line(self):
        write_status(self.paths, "j-4", state="done", exit_code=75)
        (self.paths.job_dir("j-4") / "log").write_bytes(b"tempfail\n")
        out = io.BytesIO()
        self.assertEqual(cli.main(["attach", "j-4"], stdout=out, env=self.env()), 75)
        self.assertEqual(out.getvalue(), b"tempfail\n")

    def test_unknown_and_bad_job_ids_are_devbox_errors(self):
        for job in ("nope", "../x"):
            out = io.BytesIO()
            self.assertEqual(cli.main(["attach", job], stdout=out, env=self.env()), 125)
            self.assertIn(b"devbox: error", out.getvalue())

    def test_no_scheduler_is_a_devbox_error(self):
        out = io.BytesIO()
        code = cli.main(["run", "--base", "abc", "--", "true"], stdout=out, env=self.env())
        self.assertEqual(code, 125)
        self.assertIn(b"devbox: error", out.getvalue())


@unittest.skipUnless(POSIX, "Unix sockets need POSIX asyncio")
class SocketTest(AsyncTempBox):
    async def asyncSetUp(self):
        self.runner = FakeRunner()
        self.mem = 64.0
        self.scheduler = Scheduler(
            config(slots=1),
            self.paths,
            self.runner,
            mem_reader=lambda: self.mem,
            disk_reader=lambda _p: 500.0,
            base_env={"PATH": "/bin"},
        )
        self.scheduler.start()
        self.server = await serve(self.scheduler, self.paths.socket)
        self.env = {"DEVBOX_ROOT": str(self.paths.root), "DEVBOX_RUN": str(self.paths.run)}

    async def asyncTearDown(self):
        self.server.close()
        await self.server.wait_closed()

    def cli(self, args, stdin=b""):
        out = io.BytesIO()
        code = cli.main(args, stdin=io.BytesIO(stdin), stdout=out, env=self.env, poll=0.02)
        return code, out.getvalue()

    async def test_run_prints_the_job_its_queue_position_then_output(self):
        first = self.scheduler.submit(JobRequest(base="abc", argv=["work", "a"]))
        await self.runner.started("a")

        args = ["run", "--base", "abc", "--bundle-stdin", "--patch", "ZGlmZg==", "--", "work", "b"]
        task = asyncio.create_task(asyncio.to_thread(self.cli, args, b"BUNDLE"))
        for _ in range(200):
            if len(self.scheduler.queue):
                break
            await asyncio.sleep(0.01)
        self.assertEqual(len(self.scheduler.queue), 1)
        self.runner.finish("a")
        await first.done.wait()
        await self.runner.started("b")
        (job_id,) = [j for j in self.scheduler.jobs if j != first.id]
        self.assertEqual((self.paths.job_dir(job_id) / "bundle").read_bytes(), b"BUNDLE")
        self.assertEqual((self.paths.job_dir(job_id) / "patch").read_bytes(), b"diff")
        self.runner.finish("b", 5)
        code, out = await asyncio.wait_for(task, 10)

        self.assertEqual(code, 5)
        lines = out.decode().splitlines()
        self.assertTrue(lines[0].startswith("devbox: job "), lines)
        self.assertEqual(lines[1], "devbox: queued, position 1")
        self.assertIn("out work b", lines)
        self.assertEqual(lines[0].split()[-1], job_id)
        self.assertFalse((self.paths.job_dir(job_id) / "bundle").exists())
        self.assertFalse((self.paths.job_dir(job_id) / "patch").exists())

    async def test_a_bad_request_is_a_devbox_error(self):
        code, out = await asyncio.to_thread(self.cli, ["run", "--base=-x", "--", "true"])
        self.assertEqual(code, 125)
        self.assertIn(b"devbox: error", out)

    async def test_status_json(self):
        code, out = await asyncio.to_thread(self.cli, ["status", "--json"])
        self.assertEqual(code, 0)
        st = json.loads(out)
        self.assertEqual(st["slots"], [{"slot": 0, "job": None, "state": "idle"}])
        self.assertEqual(st["queue"], [])
        self.assertEqual(st["free_mem_gb"], 64.0)

        code, out = await asyncio.to_thread(self.cli, ["status"])
        self.assertEqual(code, 0)
        self.assertIn(b"slots: 0/1 busy", out)
        self.assertIn(b"free disk: 500.0 GB (cleanup under 80 GB, up to 120 GB)", out)
        self.assertNotIn(b"last cleanup", out)

        self.scheduler.last_cleanup = {"at": 1, "removed": ["slot 1 target"], "freed_gb": 20.5, "reason": "low disk"}
        code, out = await asyncio.to_thread(self.cli, ["status"])
        self.assertIn(b"last cleanup: low disk, freed 20.5 GB: slot 1 target", out)

    async def test_clean_marks_a_busy_slot_and_status_shows_it(self):
        first = self.scheduler.submit(JobRequest(base="abc", argv=["work", "a"]))
        await self.runner.started("a")
        code, out = await asyncio.to_thread(self.cli, ["clean", "0"])
        self.assertEqual(code, 0)
        self.assertIn(b"devbox: slot 0: clean-pending", out)
        code, out = await asyncio.to_thread(self.cli, ["status"])
        self.assertIn(("  slot 0: %s (clean pending: requested)" % first.id).encode(), out)
        code, out = await asyncio.to_thread(self.cli, ["status", "--json"])
        self.assertEqual(json.loads(out)["slots"][0]["state"], "clean-pending")
        with contextlib.redirect_stderr(io.StringIO()):
            self.runner.finish("a")
            await first.done.wait()
            await self.scheduler.wait_for_trash()

    async def test_clean_of_a_bad_slot_is_a_devbox_error(self):
        code, out = await asyncio.to_thread(self.cli, ["clean", "7"])
        self.assertEqual(code, 125)
        self.assertIn(b"devbox: error: no slot 7", out)

    async def test_status_lists_a_cleaning_slot(self):
        status = self.scheduler.status()
        status["slots"][0].update(state="cleaning", clean_reason="size cap", freeing_bytes=103 * 1024**3)
        with mock.patch.object(self.scheduler, "status", return_value=status):
            code, out = await asyncio.to_thread(self.cli, ["status"])
        self.assertIn(b"slots: 0/1 busy, 1 cleaning", out)
        self.assertIn(b"  slot 0: cleaning (size cap, 103.0 GB)", out)

    async def test_an_evicting_box_refuses_jobs_with_75_and_the_eviction_line(self):
        self.paths.preempt.parent.mkdir(parents=True)
        self.paths.preempt.write_text('{"event_id": "e", "not_before": "soon"}')
        self.scheduler.check_eviction()
        code, out = await asyncio.to_thread(self.cli, ["run", "--base", "abc", "--bundle-stdin", "--", "true"], b"B")
        self.assertEqual(code, 75)
        self.assertTrue(out.decode().splitlines()[-1].startswith("devbox: evicted"), out)
        self.assertEqual(list(self.paths.incoming.iterdir()), [])

        code, out = await asyncio.to_thread(self.cli, ["status"])
        self.assertIn(b"evicting: Azure is taking this Spot VM back (not before soon)", out)

    async def test_a_running_job_evicted_mid_run_exits_75(self):
        task = asyncio.create_task(asyncio.to_thread(self.cli, ["run", "--base", "abc", "--", "work", "a"]))
        await self.runner.started("a")
        self.paths.preempt.parent.mkdir(parents=True)
        self.paths.preempt.write_text("{}")
        self.scheduler.check_eviction()
        code, out = await asyncio.wait_for(task, 10)
        self.assertEqual(code, 75)
        self.assertEqual(out.decode().splitlines()[-1], "devbox: evicted")
        self.runner.finish("a")
