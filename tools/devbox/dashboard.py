"""`devbox dashboard`: a live page about the devbox, served on this machine.

It shows the VM's power state, CPU use and load, the scheduler's slots,
queue, memory, disk and idle time, charts of the last half hour of those, the latest jobs (click one for its log), and the repo's
latest GitHub Actions runs. A background thread gathers the data; the page
asks for it every few seconds. It listens on 127.0.0.1 only and never opens
a browser itself: open the printed address.
"""

import collections
import json
import re
import subprocess
import threading
import time
import urllib.parse
from datetime import datetime, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from . import DevboxError, azure, config, remote

PAGE = Path(__file__).with_name("dashboard.html")
BOX_EVERY = 5      # seconds between scheduler and job polls while running
SLOW_EVERY = 30    # seconds between Azure power state and GitHub polls
JOB_LIMIT = 25
RUN_LIMIT = 20
LOG_BYTES = 24000
IDLE_STOP_SECONDS = 30 * 60
JOB_ID = re.compile(r"^[A-Za-z0-9][A-Za-z0-9-]{0,63}$")
JOBS_DIR = "/srv/devbox/jobs"
HISTORY_POINTS = 360  # 30 minutes at one point per BOX_EVERY
GB_KB = 1024 * 1024   # /proc/meminfo counts kB; the scheduler's GB are GiB
STATS_MARK = "@@devbox-stats "

# The scheduler status and the box's CPU and memory numbers in one ssh login:
# the status JSON, then "@@devbox-stats <its exit code>", then the first line
# of /proc/stat, /proc/loadavg, the core count and the MemTotal line.
STATS_SCRIPT = (
    "s=$(devbox-job status --json); c=$?; "
    'printf "%%s\\n%s%%s\\n" "$s" "$c"; '
    "head -n 1 /proc/stat; cat /proc/loadavg; nproc; grep '^MemTotal:' /proc/meminfo"
    % STATS_MARK
)

# Lists the newest job folders: "<id>\t<mtime>\t<status.json>" per line.
JOBS_SCRIPT = (
    "cd %s 2>/dev/null || exit 0; "
    "for d in $(ls -t | head -n %d); do "
    's=$(cat "$d/status.json" 2>/dev/null) || continue; '
    'printf "%%s\\t%%s\\t%%s\\n" "$d" "$(stat -c %%Y "$d/status.json")" "$s"; '
    "done" % (JOBS_DIR, JOB_LIMIT)
)

GH_FIELDS = "databaseId,displayTitle,workflowName,status,conclusion,createdAt,updatedAt,url,headBranch,event"


def run_gh(argv, cwd):
    try:
        result = subprocess.run(
            argv, cwd=str(cwd), stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
            stderr=subprocess.PIPE, timeout=30, creationflags=remote.NO_WINDOW,
        )
    except FileNotFoundError:
        raise DevboxError("gh is not installed, so GitHub runs are hidden")
    except subprocess.TimeoutExpired:
        raise DevboxError("gh took too long")
    if result.returncode != 0:
        raise DevboxError("gh failed: %s" % result.stderr.decode("utf-8", "replace").strip()[:200])
    return result.stdout


def job_started(job_id):
    """Job ids start with their UTC start time: 20261223-201500-ab12cd34."""
    try:
        stamp = datetime.strptime(job_id[:15], "%Y%m%d-%H%M%S").replace(tzinfo=timezone.utc)
    except ValueError:
        return None
    return int(stamp.timestamp())


def parse_jobs(text):
    jobs = []
    for line in text.splitlines():
        parts = line.split("\t", 2)
        if len(parts) != 3:
            continue
        job_id, mtime, raw = parts
        try:
            status = json.loads(raw)
            mtime = int(mtime)
        except ValueError:
            continue
        if not isinstance(status, dict):
            continue
        argv = status.get("argv") or []
        jobs.append({
            "id": job_id,
            "state": status.get("state"),
            "slot": status.get("slot"),
            "exit_code": status.get("exit_code"),
            "command": " ".join(a for a in argv if isinstance(a, str)),
            "base": status.get("base"),
            "started": job_started(job_id),
            "updated": mtime,
        })
    return jobs


def parse_stats(text):
    """Splits the STATS_SCRIPT output into (status text, its exit code, stats).
    stats has cpu_total and cpu_idle (jiffies), load1/5/15, cores and
    mem_total_gb; a value it cannot read is None."""
    status, mark, rest = text.partition("\n" + STATS_MARK)
    if not mark:
        raise ValueError("the box sent no CPU numbers")
    lines = rest.splitlines()
    try:
        code = int(lines[0])
    except (IndexError, ValueError):
        code = None
    stats = {"cpu_total": None, "cpu_idle": None, "load1": None, "load5": None,
             "load15": None, "cores": None, "mem_total_gb": None}
    for line in lines[1:]:
        fields = line.split()
        try:
            if fields[:1] == ["cpu"]:
                # user nice system idle iowait irq softirq steal; guest time is
                # already inside user and nice.
                ticks = [int(f) for f in fields[1:9]]
                stats["cpu_total"] = sum(ticks)
                stats["cpu_idle"] = ticks[3] + (ticks[4] if len(ticks) > 4 else 0)
            elif fields[:1] == ["MemTotal:"]:
                stats["mem_total_gb"] = round(int(fields[1]) / GB_KB, 1)
            elif len(fields) == 1 and fields[0].isdigit():
                stats["cores"] = int(fields[0])
            elif len(fields) >= 3 and "/" in "".join(fields[3:4]):
                stats["load1"], stats["load5"], stats["load15"] = (float(f) for f in fields[:3])
        except (IndexError, ValueError):
            continue
    return status, code, stats


def cpu_percent(before, after):
    """Busy share of the CPU between two /proc/stat readings, or None when
    there is no earlier reading or the counters went back (a reboot)."""
    if not before or not after or None in (before[0], before[1], after[0], after[1]):
        return None
    total = after[0] - before[0]
    idle = after[1] - before[1]
    if total <= 0 or idle < 0 or idle > total:
        return None
    return round(100.0 * (total - idle) / total, 1)


class Capture:
    def __init__(self):
        self.chunks = []

    def __call__(self, chunk):
        self.chunks.append(chunk)

    def text(self):
        return b"".join(self.chunks).decode("utf-8", "replace")


class Collector:
    """Gathers the dashboard's state. `poll(now)` refreshes whatever is due."""

    def __init__(self, cfg, deps, gh=run_gh, wall=time.time):
        self.cfg = cfg
        self.deps = deps
        self.gh = gh
        self.wall = wall
        self.azure = azure.Azure(cfg, deps.opener, clock=deps.clock)
        self.box = remote.Remote(cfg.get("tailscale_host"), deps)
        self.lock = threading.Lock()
        self.state = {
            "vm": {"name": cfg.get("vm_name"), "power": None, "error": None},
            "box": None, "box_error": None,
            "jobs": [], "jobs_error": None,
            "runs": [], "runs_error": None,
            "cpu": None, "mem_total_gb": None,
            "idle_stop_seconds": IDLE_STOP_SECONDS,
            "updated": None,
        }
        self._slow_at = None
        self._box_at = None
        self._cpu_ticks = None
        self.history = collections.deque(maxlen=HISTORY_POINTS)

    def snapshot(self):
        with self.lock:
            state = dict(self.state, history=list(self.history))
            return json.loads(json.dumps(state))

    def _set(self, **values):
        with self.lock:
            self.state.update(values)
            self.state["updated"] = int(self.wall())

    def _ssh_text(self, remote_argv):
        capture = Capture()
        code, stderr = self.box._ssh(remote_argv, capture, options=remote.PROBE_OPTIONS, show_errors=False)
        if code != 0:
            detail = stderr.strip().splitlines()[-1] if stderr.strip() else "exit %d" % code
            raise DevboxError("ssh to the box failed: %s" % detail[:200])
        return capture.text()

    def poll_power(self):
        try:
            power = self.azure.power_state()
            vm = {"name": self.cfg.get("vm_name"), "power": power, "error": None}
        except DevboxError as error:
            vm = {"name": self.cfg.get("vm_name"), "power": None, "error": str(error)}
        self._set(vm=vm)
        return vm["power"]

    def poll_runs(self):
        argv = ["gh", "run", "list", "--limit", "60", "--json", GH_FIELDS]
        try:
            runs = json.loads(self.gh(argv, self.deps.repo_root) or b"[]")
            # Runs started by other runs (bot comments and the like) are noise.
            runs = [r for r in runs if r.get("event") != "workflow_run"][:RUN_LIMIT]
            self._set(runs=runs, runs_error=None)
        except (DevboxError, ValueError) as error:
            self._set(runs_error=str(error))

    def poll_box(self):
        box, cpu, mem_total = None, None, None
        try:
            status, code, stats = parse_stats(self._ssh_text(["sh", "-c", STATS_SCRIPT]))
            ticks = (stats["cpu_total"], stats["cpu_idle"])
            cpu = {
                "percent": cpu_percent(self._cpu_ticks, ticks),
                "load1": stats["load1"], "load5": stats["load5"], "load15": stats["load15"],
                "cores": stats["cores"],
            }
            self._cpu_ticks = ticks
            mem_total = stats["mem_total_gb"]
            if code != 0:
                raise DevboxError("devbox-job status failed (exit %s)" % code)
            box = json.loads(status)
            self._set(box=box, box_error=None, cpu=cpu, mem_total_gb=mem_total)
        except (DevboxError, ValueError) as error:
            self._set(box=None, box_error=str(error), cpu=cpu, mem_total_gb=mem_total)
        self._record(box, cpu, mem_total)
        try:
            self._set(jobs=parse_jobs(self._ssh_text(["sh", "-c", JOBS_SCRIPT])), jobs_error=None)
        except DevboxError as error:
            self._set(jobs_error=str(error))

    def _record(self, box, cpu, mem_total):
        point = {"t": int(self.wall()), "cpu": cpu and cpu["percent"], "mem_used_gb": None,
                 "busy_slots": None, "queue": None, "disk_free_gb": None}
        if isinstance(box, dict):
            free = box.get("free_mem_gb")
            if isinstance(free, (int, float)):
                point["mem_used_gb"] = round((mem_total or 128) - free, 1)
            slots = box.get("slots") or []
            point["busy_slots"] = sum(1 for s in slots if isinstance(s, dict) and s.get("job"))
            point["queue"] = len(box.get("queue") or [])
            point["disk_free_gb"] = box.get("free_disk_gb")
        with self.lock:
            self.history.append(point)

    def poll(self, now):
        if self._slow_at is None or now - self._slow_at >= SLOW_EVERY:
            self._slow_at = now
            self.poll_power()
            self.poll_runs()
        power = self.state["vm"]["power"]
        if power == "running":
            if self._box_at is None or now - self._box_at >= BOX_EVERY:
                self._box_at = now
                self.poll_box()
        elif power is not None:
            self._cpu_ticks = None
            self._set(box=None, box_error=None, cpu=None)

    def log(self, job_id):
        if not JOB_ID.match(job_id or ""):
            raise DevboxError("bad job id")
        return self._ssh_text(["tail", "-c", str(LOG_BYTES), "%s/%s/log" % (JOBS_DIR, job_id)])


def make_handler(collector):
    class Handler(BaseHTTPRequestHandler):
        def _send(self, code, body, kind):
            self.send_response(code)
            self.send_header("Content-Type", kind)
            self.send_header("Cache-Control", "no-store")
            self.end_headers()
            self.wfile.write(body)

        def do_GET(self):
            url = urllib.parse.urlsplit(self.path)
            if url.path == "/":
                self._send(200, PAGE.read_bytes(), "text/html; charset=utf-8")
            elif url.path == "/api/state":
                self._send(200, json.dumps(collector.snapshot()).encode(), "application/json")
            elif url.path == "/api/log":
                job_id = urllib.parse.parse_qs(url.query).get("id", [""])[0]
                try:
                    body, code = collector.log(job_id).encode(), 200
                except DevboxError as error:
                    body, code = str(error).encode(), 400
                self._send(code, body, "text/plain; charset=utf-8")
            else:
                self._send(404, b"not found", "text/plain")

        def log_message(self, *args):
            pass

    return Handler


def serve(deps, port):
    cfg = config.load(deps)
    collector = Collector(cfg, deps)
    stop = threading.Event()

    def loop():
        while not stop.is_set():
            try:
                collector.poll(time.monotonic())
            except Exception as error:  # keep the page alive whatever happens
                collector._set(box_error="dashboard error: %s" % error)
            stop.wait(1)

    threading.Thread(target=loop, daemon=True).start()
    try:
        server = ThreadingHTTPServer(("127.0.0.1", port), make_handler(collector))
    except OSError as error:
        raise DevboxError("cannot listen on 127.0.0.1:%d: %s" % (port, error))
    deps.err.write("devbox: dashboard at http://127.0.0.1:%d (ctrl+c to stop)\n" % port)
    deps.err.flush()
    try:
        server.serve_forever()
    finally:
        stop.set()
        server.server_close()
    return 0
