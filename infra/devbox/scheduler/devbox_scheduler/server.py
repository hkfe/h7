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
        or {"event": "evicted", "message": ...}  (Azure is evicting the VM)
    {"op": "status"} -> one line with slots, queue, memory, disk, idle,
        and `evicting`.
    {"op": "clean", "slot": n} -> {"event": "clean", "slot": n, "state": ...}
        cleans slot n's target dir: now when it is idle, else once its job
        ends ("clean-pending"). A running job is never stopped.

Slot cleaning: a slot whose target dir is over slot_target_max_gb (from
the last size check), or that frees up while free disk is under the floor,
or that an admin asked for, is put in the "cleaning" state before any job
can take it. Its target dir is renamed into /srv/devbox/trash, which is
instant, and the slot goes back to work; the trash is deleted by one
low-priority background thread.

Spot eviction: root's watcher (nixos/modules/spot.nix) polls Azure's
Scheduled Events and, on a Preempt event (about 30 s notice), writes
Paths.preempt. From then on no job starts or is accepted, queued jobs end
at once and running ones are marked done, all with EXIT_EVICTED, so their
clients start the box again and re-submit them. If the event goes away
(Azure cancelled it), the scheduler takes jobs again.

Job output goes only to /srv/devbox/jobs/<id>/log, and the result to
status.json beside it; `devbox-job` follows those files, so a dropped
connection never stops a job and `attach` reads the same stream.
"""

import asyncio
import collections
import json
import os
import shutil
import subprocess
import sys
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from . import jobs as jobs_mod
from .cleanup import GB, dir_size_bytes, drop_job_inputs, move_target_aside, prune_jobs, remove_tree, run_cleanup
from .config import Paths, load_config
from .jobs import EXIT_DEVBOX, EXIT_EVICTED, EXIT_TIMEOUT, JobRequest, ProcessRunner
from .memory import free_disk_gb, free_memory_gb
from .queue import JobQueue
from .slots import Slots

EVICTED_NOTE = (
    "devbox: Azure is evicting this Spot VM; the job stops here and `devbox run` "
    "starts the box again and re-submits it\n"
)
RESTARTED_ERROR = (
    "the box stopped or the scheduler restarted while this job ran "
    "(a Spot eviction, the uptime cap or a crash); `devbox run` re-submits it"
)
TMP_CLEAN_SECS = 30 * 60  # the temp sweep runs at most this often
ALARM_SECS = 60  # the emergency warning repeats at most this often
CLEANINGS_KEPT = 50  # finished slot cleanings that status lists
_OWN_UID = object()


def _lower_priority():
    """Runs once in the trash thread: the lowest CPU priority for that
    thread only (Linux nices threads one by one). Disks on BFQ derive the
    I/O priority from it too. Elsewhere it does nothing."""
    if not sys.platform.startswith("linux"):
        return
    try:
        os.setpriority(os.PRIO_PROCESS, threading.get_native_id(), 19)
    except (AttributeError, OSError):
        pass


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
        self.evicted = False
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
        self,
        config,
        paths,
        runner,
        *,
        mem_reader,
        disk_reader,
        clock=None,
        base_env=None,
        uid=_OWN_UID,
        remover=None,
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
        # Slot cleaning. remover(path, progress) deletes a trash dir and
        # returns the bytes it freed.
        self.remover = remover or remove_tree
        self.target_sizes = {}  # slot -> bytes, from the last size check
        self.cleanings = collections.deque(maxlen=CLEANINGS_KEPT)
        self._slot_cleaning = {}  # slot -> {"reason", "since", "bytes"}
        self._trash = {}  # trash dir -> {"slot", "since", "bytes", "progress"}
        self._clean_tasks = set()
        self._trash_pool = None
        # What root's Spot watcher wrote while Azure is evicting the VM.
        self.evicting = None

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
                # The job's process died with the box or the scheduler, so
                # running it again is safe; the client does that.
                data.update(state="done", exit_code=EXIT_EVICTED, evicted=True, error=RESTARTED_ERROR)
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
            self.check_eviction()
            if _due(self._last_maintenance, self.config.maintenance_secs, self.clock()):
                self.maintain()
            self.dispatch()

    # Spot eviction

    def _read_preempt(self):
        """What the watcher wrote, or None when there is no eviction."""
        try:
            text = self.paths.preempt.read_text(encoding="utf-8")
        except OSError:
            # Missing, or a dir we cannot read: no eviction. A false one would
            # refuse every job; a missed one still ends in a dropped
            # connection, which the client handles the same way.
            return None
        try:
            data = json.loads(text)
        except ValueError:
            return {}
        return data if isinstance(data, dict) else {}

    def check_eviction(self):
        """Follows the watcher's file: evicts once when it appears, takes
        jobs again when it goes away."""
        info = self._read_preempt()
        if info is not None and self.evicting is None:
            self.evict(info)
        elif info is None and self.evicting is not None:
            self.evicting = None
            print("devbox-scheduler: the eviction was cancelled; taking jobs again", file=sys.stderr, flush=True)
            self.dispatch()

    def evict(self, info):
        """Azure takes the VM in about 30 s. Queued jobs end now and running
        ones are marked done (their processes go with the VM), all with
        EXIT_EVICTED, so every client re-submits at once instead of waiting
        for a connection that will drop."""
        self.evicting = {"not_before": info.get("not_before"), "event_id": info.get("event_id")}
        print(
            f"devbox-scheduler: Azure is evicting this Spot VM (not before {info.get('not_before')}); "
            "no new jobs, re-queueing the running and queued ones",
            file=sys.stderr,
            flush=True,
        )
        queued = list(self.queue)
        while len(self.queue):
            self.queue.pop()
        for job in list(self.jobs.values()):
            if job.state == "done" or job.evicted:
                continue
            job.evicted = True
            self._log_quietly(job, EVICTED_NOTE)
            if job.id in queued:
                job.state = "done"
                job.exit_code = EXIT_EVICTED
                job.position = None
                drop_job_inputs(job.dir)
                job.events.put_nowait({"event": "done", "exit_code": EXIT_EVICTED})
                job.done.set()
            try:
                self._write_status(job, state="done", exit_code=EXIT_EVICTED)
            except OSError as e:
                print(f"devbox-scheduler: marking job {job.id} evicted: {e}", file=sys.stderr)
        try:
            self._update_idle()
        except OSError:
            pass

    # Disk

    def maintain(self):
        """The periodic check: the watermarks, the size cap and the temp
        sweep when they are due, and old job dirs. Returns the cleanup
        task, or None when one is already running."""
        if self._cleanup_task is not None:
            return None
        now = self.clock()
        self._last_maintenance = now
        self._sweep_trash()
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
        low = self._projected_free_gb() < self.config.disk_floor_gb
        plan = dict(
            busy=self.slots.busy(),
            cleaning=self.slots.cleaning(),
            emergency=emergency,
            size_check=size_check,
            tmp=tmp,
            prune=prune,
            # Busy slots live under the data disk root, so this keeps them.
            keep=(self.paths.root, self.paths.run),
            busy_since=min(started) if started else None,
        )
        self._cleanup_task = asyncio.get_running_loop().create_task(self._clean_disk(plan, low))
        return self._cleanup_task

    def _projected_free_gb(self):
        """Free disk plus what trash deletes and slot cleanings in flight
        will still free, as far as their sizes are known."""
        coming = sum(max((t["bytes"] or 0) - t["progress"][0], 0) for t in self._trash.values())
        coming += sum(c["bytes"] or 0 for c in self._slot_cleaning.values())
        return self.disk_reader(self.paths.root) + coming / GB

    # Slot cleaning

    def request_clean(self, n):
        """An admin asked to clean slot n. An idle slot is cleaned now; a
        busy one is marked clean-pending and cleaned when its job ends.
        Returns the slot's state."""
        if type(n) is not int or not 0 <= n < self.config.slots:
            raise ValueError(f"no slot {n!r}")
        state = self.slots.state(n)
        if state in ("busy", "clean-pending"):
            self.slots.mark_pending(n, "requested")
        elif state == "idle":
            self._begin_slot_clean(n, "requested")
        return self.slots.state(n)

    def _clean_reason(self, n):
        """Why slot n, just freed, is cleaned before its next job, or None."""
        pending = self.slots.take_pending(n)
        if pending:
            return pending
        if not os.path.lexists(self.paths.slot_target(n)):
            return None
        cap = self.config.slot_target_max_gb
        if cap > 0 and (self.target_sizes.get(n) or 0) > cap * GB:
            return "size cap"
        if self._projected_free_gb() < self.config.disk_floor_gb:
            return "low disk"
        return None

    def _begin_slot_clean(self, n, reason):
        self.slots.begin_cleaning(n)
        self._slot_cleaning[n] = {"reason": reason, "since": int(self.clock()), "bytes": self.target_sizes.get(n)}
        try:
            self._track(asyncio.get_running_loop().create_task(self._clean_slot(n, reason)))
        except BaseException:
            self._slot_cleaning.pop(n, None)
            self.slots.end_cleaning(n)
            raise

    def _track(self, task):
        self._clean_tasks.add(task)
        task.add_done_callback(self._clean_tasks.discard)

    async def _clean_slot(self, n, reason):
        """Moves slot n's target dir into the trash, then gives the slot
        back. The size, when not known from the size check, is measured
        first, so status can show what is being freed."""
        info = self._slot_cleaning[n]
        aside = None
        moved = False
        try:
            if info["bytes"] is None:
                info["bytes"] = await asyncio.to_thread(dir_size_bytes, self.paths.slot_target(n))
            aside = await asyncio.to_thread(move_target_aside, self.paths, n, self.clock())
            moved = True
        except Exception as e:  # noqa: BLE001 - the slot must come back whatever happens
            print(f"devbox-scheduler: cleaning slot {n}: {e}", file=sys.stderr, flush=True)
        finally:
            self._slot_cleaning.pop(n, None)
            self.slots.end_cleaning(n)
        if moved:
            self.target_sizes.pop(n, None)
        size = info["bytes"] or 0
        entry = {
            "slot": n,
            "start": info["since"],
            "end": int(self.clock()),
            "reason": reason,
            "bytes": info["bytes"],
            "freed_bytes": None if aside is not None else 0,
        }
        self.cleanings.append(entry)
        if aside is not None:
            print(
                f"devbox-scheduler: slot {n} cleaned ({reason}): moved its target dir aside; "
                f"deleting {size / GB:.1f} GB in the background",
                file=sys.stderr,
                flush=True,
            )
            self._delete_in_background(aside, n, info["bytes"], entry)
        self.dispatch()

    def _delete_in_background(self, path, slot, size, entry):
        info = {"slot": slot, "since": int(self.clock()), "bytes": size, "progress": [0]}
        self._trash[path] = info
        self._track(asyncio.get_running_loop().create_task(self._delete_trash(path, info, entry)))

    async def _delete_trash(self, path, info, entry):
        loop = asyncio.get_running_loop()
        if self._trash_pool is None:
            self._trash_pool = ThreadPoolExecutor(1, "devbox-trash", initializer=_lower_priority)
        try:
            freed = await loop.run_in_executor(self._trash_pool, self.remover, path, info["progress"])
        except Exception as e:  # noqa: BLE001 - the next maintenance tries again
            freed = info["progress"][0]
            print(f"devbox-scheduler: deleting {path}: {e}", file=sys.stderr, flush=True)
        finally:
            self._trash.pop(path, None)
        if entry is None:
            return
        entry["freed_bytes"] = freed
        self.last_cleanup = {
            "at": int(self.clock()),
            "removed": [f"slot {entry['slot']} target"],
            "freed_gb": round(freed / GB, 1),
            "reason": entry["reason"],
        }
        print(
            f"devbox-scheduler: slot {entry['slot']} target deleted ({entry['reason']}): freed {freed / GB:.1f} GB",
            file=sys.stderr,
            flush=True,
        )

    def _sweep_trash(self):
        """Deletes trash a previous run left (a restart or a stopped VM)."""
        try:
            left = [p for p in self.paths.trash.iterdir() if p not in self._trash]
        except OSError:
            return
        for path in left:
            self._delete_in_background(path, None, None, None)

    async def wait_for_trash(self):
        """Waits until no slot cleaning or trash delete is in flight."""
        # Looks at done() rather than the set: a task's done callback runs a
        # loop turn after it ends, and awaiting tasks that are all done
        # need not give the loop that turn.
        while True:
            running = [t for t in self._clean_tasks if not t.done()]
            if not running:
                return
            await asyncio.wait(running)

    # Jobs

    def submit(self, request):
        if self.evicting is not None:
            raise Evicting("Azure is evicting this Spot VM; `devbox run` starts it again and re-submits")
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
        loop; no job starts until that is done. Nothing starts while the VM
        is being evicted."""
        if self.evicting is not None:
            return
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

    async def _clean_disk(self, plan, low=False):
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
            pending = []
            try:
                pending = self._after_cleanup(report, low or plan["emergency"])
            except Exception as e:  # noqa: BLE001 - jobs still start
                print(f"devbox-scheduler: after cleanup: {e}", file=sys.stderr, flush=True)
            self._report(report, plan["emergency"], low, pending)
        self.dispatch(cleaned=True)

    def _after_cleanup(self, report, low):
        """Uses the size check on busy slots: one over the cap is cleaned
        when its job ends (now, if it ended during the check). When the
        disk is still low and nothing is being cleaned, the busy slot with
        the largest target dir is marked too. Returns the slots marked."""
        self.target_sizes.update(report.sizes)
        marked = []
        for n in report.oversized_busy:
            state = self.slots.state(n)
            if state == "idle":
                self._begin_slot_clean(n, "size cap")
            elif state in ("busy", "clean-pending"):
                self.slots.mark_pending(n, "size cap")
                marked.append(n)
        if not low or self._projected_free_gb() >= self.config.disk_floor_gb:
            return marked
        busy = self.slots.busy()
        if self.slots.cleaning() or any(self.slots.pending_reason(n) for n in busy):
            return marked
        sized = [(self.target_sizes.get(n) or 0, n) for n in busy]
        sized = [(size, n) for size, n in sized if size > 0]
        if sized:
            _size, n = max(sized)
            self.slots.mark_pending(n, "low disk")
            marked.append(n)
        return marked

    def _report(self, report, emergency, low=False, pending=()):
        """One stderr line per cleanup that removed something, and a loud
        one in an emergency. A low-disk or emergency pass is recorded even
        when it could free nothing, so status says so."""
        now = self.clock()
        slot_removed = any(what.startswith("slot ") for what, _why in report.removed)
        if emergency and (report.removed or _due(self._last_alarm, ALARM_SECS, now)):
            self._last_alarm = now
            idle = "" if slot_removed else "; no slot was idle with a target dir, so slots are cleaned as their jobs end"
            print(
                f"devbox-scheduler: EMERGENCY: free disk {report.free_before:.1f} GB is under "
                f"{self.config.disk_floor_gb / 3:.1f} GB; freed {report.freed_gb:.1f} GB from idle target "
                f"dirs and old temp entries{idle}; running jobs are left alone",
                file=sys.stderr,
                flush=True,
            )
        if not (report.removed or emergency or low):
            return
        removed = [what for what, _why in report.removed]
        self.last_cleanup = {
            "at": int(now),
            "removed": removed,
            "freed_gb": round(report.freed_gb, 1),
            "reason": report.reason or ("emergency" if emergency else "low disk"),
            "pending": sorted(pending),
        }
        if not report.removed:
            return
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
        release, and once every slot had leaked no job could ever start.
        An evicted job keeps EXIT_EVICTED: its client already re-submitted."""
        if job.evicted:
            code = EXIT_EVICTED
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
            self._clean_if_needed(job.slot)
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

    def _clean_if_needed(self, n):
        """Puts slot n, just freed, into cleaning when it needs it, before
        dispatch can give it a job."""
        try:
            reason = self._clean_reason(n)
            if reason:
                self._begin_slot_clean(n, reason)
        except Exception as e:  # noqa: BLE001 - the slot stays usable
            print(f"devbox-scheduler: slot {n} clean check: {e}", file=sys.stderr, flush=True)

    # State on disk

    def _write_status(self, job, state=None, exit_code=None):
        data = {
            "id": job.id,
            "state": state or job.state,
            "slot": job.slot,
            "exit_code": job.exit_code if exit_code is None else exit_code,
            "argv": job.request.argv,
            "base": job.request.base,
        }
        if job.evicted:
            data["evicted"] = True
        write_json(job.dir / "status.json", data)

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
            "slots": [self._slot_status(n, running.get(n)) for n in range(self.config.slots)],
            "queue": list(self.queue),
            "free_mem_gb": round(self.mem_reader(), 1),
            "mem_floor_gb": self.config.mem_floor_gb,
            "free_disk_gb": round(self.disk_reader(self.paths.root), 1),
            "disk_floor_gb": self.config.disk_floor_gb,
            "disk_target_gb": self.config.disk_target_gb,
            "last_cleanup": self.last_cleanup,
            "idle_seconds": idle_seconds,
            "trash": [
                {"slot": t["slot"], "since": t["since"], "bytes": t["bytes"], "freed_bytes": t["progress"][0]}
                for t in self._trash.values()
            ],
            "cleanings": list(self.cleanings),
            "evicting": self.evicting,
        }

    def _slot_status(self, n, job):
        """One slot's entry. "slot" and "job" are what old clients read;
        "state" is idle, busy, clean-pending or cleaning."""
        entry = {"slot": n, "job": job, "state": self.slots.state(n)}
        cleaning = self._slot_cleaning.get(n)
        if cleaning is not None:
            entry["clean_reason"] = cleaning["reason"]
            entry["cleaning_since"] = cleaning["since"]
            entry["freeing_bytes"] = cleaning["bytes"]
        elif self.slots.pending_reason(n) and entry["state"] == "clean-pending":
            entry["clean_reason"] = self.slots.pending_reason(n)
        if self.target_sizes.get(n) is not None:
            entry["target_bytes"] = self.target_sizes[n]
        return entry


class Evicting(Exception):
    """The VM is being evicted, so the scheduler takes no new job."""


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
        elif op == "clean":
            try:
                state = scheduler.request_clean(request.get("slot"))
            except ValueError as e:
                await _send(writer, {"event": "error", "message": str(e)})
                return
            await _send(writer, {"event": "clean", "slot": request["slot"], "state": state})
        elif op == "run":
            try:
                job = scheduler.submit(JobRequest.from_dict(request))
            except Evicting as e:
                await _send(writer, {"event": "evicted", "message": str(e)})
                return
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
