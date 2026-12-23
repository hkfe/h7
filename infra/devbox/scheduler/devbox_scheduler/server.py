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
from .cleanup import drop_job_inputs, ensure_disk, prune_jobs
from .config import Paths, load_config
from .jobs import EXIT_DEVBOX, EXIT_TIMEOUT, JobRequest, ProcessRunner
from .memory import free_disk_gb, free_memory_gb
from .queue import JobQueue
from .slots import Slots


class Job:
    def __init__(self, job_id, request, job_dir):
        self.id = job_id
        self.request = request
        self.dir = job_dir
        self.state = "queued"
        self.slot = None
        self.exit_code = None
        self.position = None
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


class Scheduler:
    def __init__(self, config, paths, runner, *, mem_reader, disk_reader, clock=None, base_env=None):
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
        self._cleanup_task = None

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
        """Re-checks the queue so held jobs start once memory frees up."""
        while True:
            await asyncio.sleep(poll)
            self.dispatch()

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
            if not cleaned and self.disk_reader(self.paths.root) < self.config.disk_floor_gb:
                self._cleanup_task = asyncio.get_running_loop().create_task(self._clean_disk())
                break
            job = self.jobs[self.queue.pop()]
            job.slot = self.slots.acquire()
            job.state = "running"
            job.position = None
            self._write_status(job)
            job.events.put_nowait({"event": "started", "slot": job.slot})
            job.task = asyncio.get_running_loop().create_task(self._execute(job))
        for i, job_id in enumerate(self.queue):
            job = self.jobs[job_id]
            if job.position != i + 1:
                job.position = i + 1
                job.events.put_nowait({"event": "queued", "position": i + 1})

    async def _clean_disk(self):
        # No job starts while this runs, so the busy set cannot grow.
        try:
            await asyncio.to_thread(
                ensure_disk,
                self.paths,
                self.config.slots,
                self.config.disk_floor_gb,
                self.slots.busy(),
                self.disk_reader,
            )
        except Exception as e:  # noqa: BLE001 - jobs still start; they warn on low disk
            print(f"devbox-scheduler: disk cleanup failed: {e}", file=sys.stderr)
        finally:
            self._cleanup_task = None
        self.dispatch(cleaned=True)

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
            for argv in steps:
                code = await self.runner.run(
                    argv, cwd=cwd, env=env, log=job.log, timeout=max(deadline - loop.time(), 0)
                )
                if code == EXIT_TIMEOUT:
                    return code
                if code != 0:
                    job.append_log(f"devbox: setup failed ({code}): {' '.join(argv)}\n")
                    return EXIT_DEVBOX
            return 0

        async with self._mirror_lock:
            code = await run(jobs_mod.mirror_steps(self.paths))
        if code:
            return code
        self.paths.slot_src(job.slot).parent.mkdir(parents=True, exist_ok=True)
        steps = jobs_mod.slot_steps(
            self.paths,
            job.slot,
            job.dir,
            job.request.base,
            bundle=(job.dir / "bundle").exists(),
            patch=(job.dir / "patch").exists(),
        )
        return await run(steps)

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
