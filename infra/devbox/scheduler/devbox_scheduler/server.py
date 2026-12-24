"""The scheduler daemon (`devbox-scheduler`).

It runs as the unprivileged `builder` user and listens on
/run/devbox/scheduler.sock. The protocol is JSON lines: the client sends
one request line, the scheduler answers with event lines.

    {"op": "run", "base": ..., "argv": [...], "backend": ..., "timeout": ...,
     "patch": <base64>, "bundle_path": <file under /srv/devbox/incoming>}
        -> {"event": "job", "id": ...}
           {"event": "queued", "position": n}   (zero or more)
           {"event": "started", "slot": n}      (then the scheduler hangs up)
        or {"event": "error", "message": ...}
    {"op": "status"} -> one line with slots, queue, memory, disk, idle.

Job output goes only to /srv/devbox/jobs/<id>/log, and the result to
status.json beside it; `devbox-job` follows those files, so a dropped
connection never stops a job and `attach` reads the same stream.
"""

import asyncio
import json
import os
import shutil
import subprocess
import sys
import time
from pathlib import Path

from . import jobs as jobs_mod
from .cleanup import drop_job_inputs, prune_jobs, run_cleanup
from .config import Paths, load_config
from .jobs import EXIT_DEVBOX, EXIT_TIMEOUT, JobRequest, ProcessRunner
from .memory import free_disk_gb, free_memory_gb
from .queue import JobQueue
from .slots import Slots

TMP_CLEAN_SECS = 30 * 60  # the temp sweep runs at most this often
ALARM_SECS = 60  # the emergency warning repeats at most this often
_OWN_UID = object()


def _due(last, every, now):
    """Whether `every` seconds have passed since `last` (never run counts,
    and so does a clock that went backwards)."""
    return last is None or not 0 <= now - last < every


class Job:
    def __init__(self, job_id, request, job_dir):
        self.id = job_id
        self.request = request
        self.dir = job_dir
        self.state = "queued"
        self.slot = None
        self.exit_code = None
        self.position = None
        self.started_at = None
        self.events = asyncio.Queue()
        self.done = asyncio.Event()
        self.task = None

    @property
    def log(self):
        return self.dir / "log"

    def append_log(self, text):
        with open(self.log, "ab") as f:
            f.write(text.encode())


def write_json(path, data):
    tmp = path.with_name(path.name + ".tmp")
    tmp.write_text(json.dumps(data), encoding="utf-8")
    os.replace(tmp, path)


def _log_size(path):
    try:
        return path.stat().st_size
    except OSError:
        return 0


def _read_from(path, offset, limit=64 * 1024):
    """What a step added to the job log (the last `limit` bytes of it)."""
    try:
        with open(path, "rb") as f:
            f.seek(max(offset, _log_size(path) - limit))
            return f.read().decode(errors="replace")
    except OSError:
        return ""


def _is_sync_step(argv):
    """The slot's clone or fetch from the mirror, which fails only when a
    git dir is broken (the mirror was just fetched fine)."""
    argv = argv or []
    return argv[:2] == ["git", "clone"] or (argv[:2] == ["git", "-C"] and argv[3:4] == ["fetch"])


def _replace_dir(src, dst):
    """Moves src to dst, removing whatever dst held first."""
    if dst.exists():
        shutil.rmtree(dst, ignore_errors=True)
    if src.exists():
        os.replace(src, dst)


class Scheduler:
    def __init__(
        self, config, paths, runner, *, mem_reader, disk_reader, clock=None, base_env=None, uid=_OWN_UID
    ):
        self.config = config
        self.paths = paths
        self.runner = runner
        self.mem_reader = mem_reader
        self.disk_reader = disk_reader
        self.clock = clock or time.time
        self.base_env = dict(os.environ if base_env is None else base_env)
        self.slots = Slots(config.slots)
        self.queue = JobQueue()
        self.jobs = {}
        self._mirror_lock = None
        # The one cleanup at a time; no job starts while it is set.
        self._cleanup_task = None
        self.uid = getattr(os, "getuid", lambda: None)() if uid is _OWN_UID else uid
        self.last_cleanup = None
        self._last_maintenance = None
        self._last_size_check = None
        self._last_tmp_clean = None
        self._last_alarm = None

    # Lifecycle

    def start(self):
        """Closes jobs a previous run left open, then marks the box idle."""
        self.paths.ensure()
        for status in self.paths.jobs.glob("*/status.json"):
            try:
                data = json.loads(status.read_text(encoding="utf-8"))
            except (OSError, ValueError):
                continue
            if data.get("state") != "done":
                data.update(state="done", exit_code=EXIT_DEVBOX, error="the scheduler restarted")
                write_json(status, data)
            drop_job_inputs(status.parent)
        prune_jobs(self.paths, self.clock())
        self._update_idle()

    async def run_forever(self, poll=1.0):
        """Re-checks the queue every poll seconds so held jobs start once
        memory frees up, and runs maintenance every maintenance_secs, even
        with an empty queue or every slot busy."""
        while True:
            await asyncio.sleep(poll)
            if _due(self._last_maintenance, self.config.maintenance_secs, self.clock()):
                self.maintain()
            self.dispatch()

    # Disk

    def maintain(self):
        """The periodic check: the watermarks, the size cap and the temp
        sweep when they are due, and old job dirs. Returns the cleanup
        task, or None when one is already running."""
        if self._cleanup_task is not None:
            return None
        now = self.clock()
        self._last_maintenance = now
        return self._start_cleanup(
            size_check=_due(self._last_size_check, self.config.size_check_secs, now),
            tmp=_due(self._last_tmp_clean, TMP_CLEAN_SECS, now),
            prune=True,
        )

    def _disk_low(self):
        return self.disk_reader(self.paths.root) < self.config.disk_floor_gb

    def _start_cleanup(self, *, size_check=False, tmp=False, prune=False):
        """Starts a cleanup off the event loop unless one is running. Under
        a third of the floor it is an emergency: every idle target dir and
        every old temp entry goes. Busy slots are never touched."""
        if self._cleanup_task is not None:
            return None
        now = self.clock()
        emergency = self.disk_reader(self.paths.root) < self.config.disk_floor_gb / 3
        if size_check:
            self._last_size_check = now
        if tmp or emergency:
            self._last_tmp_clean = now
        started = [j.started_at for j in self.jobs.values() if j.state == "running" and j.started_at]
        plan = dict(
            busy=self.slots.busy(),
            emergency=emergency,
            size_check=size_check,
            tmp=tmp,
            prune=prune,
            # Busy slots live under the data disk root, so this keeps them.
            keep=(self.paths.root, self.paths.run),
            busy_since=min(started) if started else None,
        )
        self._cleanup_task = asyncio.get_running_loop().create_task(self._clean_disk(plan))
        return self._cleanup_task

    # Jobs

    def submit(self, request):
        job_id = jobs_mod.new_job_id(self.clock)
        job_dir = self.paths.job_dir(job_id)
        job_dir.mkdir(parents=True)
        job = Job(job_id, request, job_dir)
        if request.bundle_path:
            bundle = Path(request.bundle_path)
            if bundle.resolve().parent != self.paths.incoming.resolve() or not bundle.is_file():
                shutil.rmtree(job_dir, ignore_errors=True)
                raise ValueError("the bundle must be a file in the incoming dir")
            os.replace(bundle, job_dir / "bundle")
        if request.patch_bytes() is not None:
            (job_dir / "patch").write_bytes(request.patch_bytes())
        job.log.touch()
        self.jobs[job_id] = job
        self.queue.push(job_id)
        self._write_status(job)
        self._update_idle()
        job.events.put_nowait({"event": "job", "id": job_id})
        self.dispatch()
        return job

    def dispatch(self, cleaned=False):
        """Starts queued jobs while a slot is free and memory is above the
        floor, then tells waiting jobs their position. When free disk is
        under the floor, idle target dirs are removed first, off the event
        loop; no job starts until that is done."""
        while len(self.queue) and self.slots.free_count():
            if self.mem_reader() < self.config.mem_floor_gb:
                break
            if self._cleanup_task is not None:
                break
            if not cleaned and self._disk_low():
                self._start_cleanup()
                break
            job = self.jobs[self.queue.pop()]
            job.slot = self.slots.acquire()
            job.state = "running"
            job.started_at = self.clock()
            job.position = None
            self._write_status(job)
            job.events.put_nowait({"event": "started", "slot": job.slot})
            job.task = asyncio.get_running_loop().create_task(self._execute(job))
        for i, job_id in enumerate(self.queue):
            job = self.jobs[job_id]
            if job.position != i + 1:
                job.position = i + 1
                job.events.put_nowait({"event": "queued", "position": i + 1})

    async def _clean_disk(self, plan):
        # No job starts while this runs, so the busy set cannot grow.
        report = None
        try:
            report = await asyncio.to_thread(
                run_cleanup,
                self.paths,
                self.config,
                disk_reader=self.disk_reader,
                now=self.clock(),
                uid=self.uid,
                **plan,
            )
        except Exception as e:  # noqa: BLE001 - jobs still start; they warn on low disk
            print(f"devbox-scheduler: disk cleanup failed: {e}", file=sys.stderr, flush=True)
        finally:
            self._cleanup_task = None
        if report is not None:
            for job_id in report.pruned:
                self.jobs.pop(job_id, None)
            self._report(report, plan["emergency"])
        self.dispatch(cleaned=True)

    def _report(self, report, emergency):
        """One stderr line per cleanup that removed something, and a loud
        one in an emergency."""
        now = self.clock()
        if emergency and (report.removed or _due(self._last_alarm, ALARM_SECS, now)):
            self._last_alarm = now
            print(
                f"devbox-scheduler: EMERGENCY: free disk {report.free_before:.1f} GB is under "
                f"{self.config.disk_floor_gb / 3:.1f} GB; removing every idle target dir and old temp "
                "entry; running jobs are left alone",
                file=sys.stderr,
                flush=True,
            )
        if not report.removed:
            return
        removed = [what for what, _why in report.removed]
        self.last_cleanup = {
            "at": int(now),
            "removed": removed,
            "freed_gb": round(report.freed_gb, 1),
            "reason": report.reason,
        }
        print(
            f"devbox-scheduler: cleanup ({report.reason}): removed {', '.join(removed)}; "
            f"freed {report.freed_gb:.1f} GB; free disk {report.free_before:.1f} -> {report.free_after:.1f} GB",
            file=sys.stderr,
            flush=True,
        )

    async def _execute(self, job):
        loop = asyncio.get_running_loop()
        req = job.request
        timeout = req.timeout or self.config.timeout_secs
        deadline = loop.time() + timeout
        if self.disk_reader(self.paths.root) < self.config.disk_floor_gb:
            job.append_log("devbox: warning: free disk is under the floor\n")
        try:
            code = await self._prepare(job, deadline)
            if code == 0:
                backend = req.backend or self.config.backend
                code = await self.runner.run(
                    jobs_mod.backend_command(req.argv, backend),
                    cwd=str(self.paths.slot_src(job.slot)),
                    env=jobs_mod.job_env(self.base_env, self.paths, job.slot, self.config),
                    log=job.log,
                    timeout=max(deadline - loop.time(), 0),
                )
        except Exception as e:  # noqa: BLE001 - any failure is a devbox error
            self._log_quietly(job, f"devbox: error: {e}\n")
            code = EXIT_DEVBOX
        if code == EXIT_TIMEOUT:
            self._log_quietly(job, f"devbox: timed out after {timeout} s, killed\n")
        self._finish(job, code)

    @staticmethod
    def _log_quietly(job, text):
        # A full disk must not stop a job from finishing and freeing its slot.
        try:
            job.append_log(text)
        except OSError:
            pass

    async def _prepare(self, job, deadline):
        loop = asyncio.get_running_loop()
        if self._mirror_lock is None:
            self._mirror_lock = asyncio.Lock()
        env = dict(self.base_env)
        cwd = str(self.paths.root)

        async def run(steps):
            """Runs steps until one fails. Returns the code and, on a
            failure, the failed step and what it printed."""
            for argv in steps:
                start = _log_size(job.log)
                code = await self.runner.run(
                    argv, cwd=cwd, env=env, log=job.log, timeout=max(deadline - loop.time(), 0)
                )
                if code == EXIT_TIMEOUT:
                    return code, argv, ""
                if code != 0:
                    output = _read_from(job.log, start)
                    job.append_log(f"devbox: setup failed ({code}): {' '.join(argv)}\n")
                    return EXIT_DEVBOX, argv, output
            return 0, None, ""

        async with self._mirror_lock:
            code = await self._update_mirror(job, run)
        if code:
            return code
        return await self._prepare_slot(job, run)

    def _heal_note(self, job, text):
        self._log_quietly(job, f"devbox: heal: {text}\n")
        print(f"devbox-scheduler: job {job.id}: heal: {text}", file=sys.stderr, flush=True)

    async def _update_mirror(self, job, run):
        """Fetches the mirror. A crash mid-write (a VM stopped during a disk
        resize) can leave empty objects or refs or stale locks that fail
        every fetch after it, so on a failure: remove those and retry once;
        if it still fails, move the mirror aside and clone it again. Should
        that clone fail too (the network, say), the old mirror comes back.
        The caller holds the mirror lock."""
        mirror = self.paths.mirror
        existed = mirror.exists()
        code, _argv, _out = await run(jobs_mod.mirror_steps(self.paths))
        if code != EXIT_DEVBOX or not existed:
            return code
        removed = await asyncio.to_thread(jobs_mod.heal_git_dir, mirror, self.clock())
        for path in removed:
            self._heal_note(job, f"removed {path}")
        self._heal_note(job, f"retrying the mirror fetch after removing {len(removed)} broken file(s)")
        code, _argv, _out = await run(jobs_mod.mirror_steps(self.paths))
        if code != EXIT_DEVBOX:
            return code
        aside = mirror.with_name(mirror.name + ".broken")
        self._heal_note(job, f"the fetch still fails; moving {mirror} to {aside} and cloning it again")
        await asyncio.to_thread(_replace_dir, mirror, aside)
        code, _argv, _out = await run(jobs_mod.mirror_create_steps(self.paths))
        if code == 0:
            self._heal_note(job, f"cloned {mirror} again")
        else:
            self._heal_note(job, f"the clone failed too; putting the old mirror back from {aside}")
            await asyncio.to_thread(_replace_dir, aside, mirror)
        return code

    async def _prepare_slot(self, job, run):
        """Brings the slot checkout to the job's base. When a step fails
        because the checkout's git dir is broken, the checkout (never its
        target/) is removed and cloned again from the mirror, which is
        cheap, then the steps run once more."""
        src = self.paths.slot_src(job.slot)
        src.parent.mkdir(parents=True, exist_ok=True)

        def steps():
            return jobs_mod.slot_steps(
                self.paths,
                job.slot,
                job.dir,
                job.request.base,
                bundle=(job.dir / "bundle").exists(),
                patch=(job.dir / "patch").exists(),
            )

        code, argv, output = await run(steps())
        if code != EXIT_DEVBOX:
            return code
        if not (_is_sync_step(argv) or jobs_mod.looks_corrupt(output)):
            return code  # a bad base, bundle or patch; a new checkout would not help
        self._heal_note(job, f"slot {job.slot} checkout looks broken; removing {src} and cloning it again")
        await asyncio.to_thread(shutil.rmtree, src, ignore_errors=True)
        code, _argv, _out = await run(steps())
        return code

    def _finish(self, job, code):
        """Frees the job's slot whatever happens on disk. With the disk full,
        writing the status file fails; before this, that skipped the slot's
        release, and once every slot had leaked no job could ever start."""
        job.exit_code = code
        job.state = "done"
        try:
            target = self.paths.slot_target(job.slot)
            if target.exists():
                os.utime(target)  # cleanup removes the least recently used first
            self._write_status(job)
            drop_job_inputs(job.dir)
            for job_id in prune_jobs(self.paths, self.clock()):
                self.jobs.pop(job_id, None)
        except OSError as e:
            print(f"devbox-scheduler: finishing job {job.id}: {e}", file=sys.stderr)
        finally:
            self.slots.release(job.slot)
            job.events.put_nowait({"event": "done", "exit_code": code})
            job.done.set()
        try:
            if self._disk_low():
                self._start_cleanup()  # the dispatch after it starts the next job
        except OSError as e:
            print(f"devbox-scheduler: disk check: {e}", file=sys.stderr)
        self.dispatch()
        try:
            self._update_idle()
        except OSError as e:
            print(f"devbox-scheduler: idle marker: {e}", file=sys.stderr)

    # State on disk

    def _write_status(self, job):
        write_json(
            job.dir / "status.json",
            {
                "id": job.id,
                "state": job.state,
                "slot": job.slot,
                "exit_code": job.exit_code,
                "argv": job.request.argv,
                "base": job.request.base,
            },
        )

    def _update_idle(self):
        busy = len(self.queue) or self.slots.busy()
        idle = self.paths.idle_since
        if busy:
            try:
                idle.unlink()
            except FileNotFoundError:
                pass
        elif not idle.exists():
            idle.write_text(f"{int(self.clock())}\n")

    def status(self):
        running = {j.slot: j.id for j in self.jobs.values() if j.state == "running"}
        idle_seconds = None
        try:
            idle_seconds = max(int(self.clock()) - int(self.paths.idle_since.read_text().strip()), 0)
        except (OSError, ValueError):
            pass
        return {
            "slots": [{"slot": n, "job": running.get(n)} for n in range(self.config.slots)],
            "queue": list(self.queue),
            "free_mem_gb": round(self.mem_reader(), 1),
            "mem_floor_gb": self.config.mem_floor_gb,
            "free_disk_gb": round(self.disk_reader(self.paths.root), 1),
            "disk_floor_gb": self.config.disk_floor_gb,
            "disk_target_gb": self.config.disk_target_gb,
            "last_cleanup": self.last_cleanup,
            "idle_seconds": idle_seconds,
        }


async def _send(writer, data):
    writer.write((json.dumps(data) + "\n").encode())
    await writer.drain()


async def handle(scheduler, reader, writer):
    try:
        line = await reader.readline()
        try:
            request = json.loads(line)
            op = request.get("op")
        except (ValueError, AttributeError):
            await _send(writer, {"event": "error", "message": "bad request"})
            return
        if op == "status":
            await _send(writer, scheduler.status())
        elif op == "run":
            try:
                job = scheduler.submit(JobRequest.from_dict(request))
            except (ValueError, TypeError, OSError) as e:
                await _send(writer, {"event": "error", "message": str(e)})
                return
            while True:
                event = await job.events.get()
                await _send(writer, event)
                if event["event"] in ("started", "done"):
                    return
        else:
            await _send(writer, {"event": "error", "message": f"unknown op {op!r}"})
    except (ConnectionError, asyncio.IncompleteReadError):
        pass  # the client left; its job keeps going
    finally:
        writer.close()


async def serve(scheduler, socket_path):
    socket_path = Path(socket_path)
    socket_path.unlink(missing_ok=True)
    server = await asyncio.start_unix_server(
        lambda r, w: handle(scheduler, r, w), path=str(socket_path), limit=1 << 24
    )
    os.chmod(socket_path, 0o660)
    return server


def start_sccache(paths, config, env):
    """Starts the sccache server outside any job's process group, so a
    timed-out job's group kill cannot take it down for other slots."""
    env = dict(env, SCCACHE_DIR=str(paths.sccache), SCCACHE_CACHE_SIZE=f"{config.sccache_max_gb}G")
    env["SCCACHE_IDLE_TIMEOUT"] = "0"
    try:
        subprocess.run(
            ["sccache", "--start-server"],
            env=env,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            start_new_session=True,
            timeout=60,
            check=False,
        )
    except (OSError, subprocess.TimeoutExpired):
        print("devbox-scheduler: sccache did not start", file=sys.stderr)


async def amain():
    config = load_config()
    paths = Paths.from_env()
    scheduler = Scheduler(
        config,
        paths,
        ProcessRunner(),
        mem_reader=free_memory_gb,
        disk_reader=free_disk_gb,
    )
    scheduler.start()
    start_sccache(paths, config, scheduler.base_env)
    server = await serve(scheduler, paths.socket)
    print(f"devbox-scheduler: {config.slots} slots, listening on {paths.socket}", file=sys.stderr, flush=True)
    async with server:
        await asyncio.gather(server.serve_forever(), scheduler.run_forever())


def main():
    try:
        asyncio.run(amain())
    except KeyboardInterrupt:
        pass
    return 0


if __name__ == "__main__":
    sys.exit(main())
