"""`devbox dashboard`: a live page about the devbox, served on this machine.

Background threads talk to the box and keep up to three hours of samples
in memory; the page asks for a time range and gets that slice, downsampled
to the width it draws.

1. THE STREAM: one long-lived ssh login runs a loop on the box that prints
   a sample every STREAM_EVERY seconds: raw /proc reads (per-core CPU,
   loadavg, uptime, meminfo, the data disk's diskstats and free space,
   net/dev) and the scheduler status. Each sample carries the box's own
   clock, so ssh latency never skews the time axis. A fresh ssh login over
   Tailscale takes 2 to 4 s, so one login per sample would land late and
   leave holes; Windows OpenSSH has no ControlMaster to reuse one either.
   When the stream drops it reconnects with backoff, and the missing span
   shows as a real gap.
2. DETAILS, every DETAILS_EVERY s on their own ssh login: the newest job
   folders' status.json files, sccache's stats and, when due, `ps` (every
   PS_EVERY s) and `du` of the slot target dirs (every DU_EVERY s).
3. CLOUD, every SLOW_EVERY s: the Azure power state, the hold (hold.py)
   and GitHub runs.

The three run on separate threads, so a slow login or a slow `gh` never
holds up the charts. All parsing happens here, so every parser is
testable. It listens on 127.0.0.1 only and never opens a browser itself.
"""

import collections
import json
import math
import re
import shlex
import subprocess
import threading
import time
import urllib.parse
from datetime import datetime, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from . import DevboxError, azure, config, hold, remote

PAGE = Path(__file__).with_name("dashboard.html")
STREAM_EVERY = 2   # seconds between samples on the stream
DETAILS_EVERY = 5  # seconds between job list and sccache polls
SLOW_EVERY = 30    # seconds between Azure power state and GitHub polls
STREAM_STALE = 15  # seconds without a line before the stream is dropped
GAP_INTERVALS = 3  # a line breaks only after this many sample intervals with no sample
BACKOFF_MAX = 30   # seconds, the longest wait between reconnects
PS_EVERY = 10      # seconds between process samples
SCCACHE_WINDOW = 60  # seconds the sccache hit rate is measured over
DU_EVERY = 60      # seconds between target dir size samples
JOB_LIMIT = 200    # newest job folders read per poll
RUN_LIMIT = 20
LOG_BYTES = 64000
IDLE_STOP_SECONDS = 30 * 60
MAX_UPTIME_SECONDS = 12 * 3600   # idle-stop.nix maxUptimeSeconds
DISK_FLOOR_GB = 30               # scheduler.nix disk_floor_gb (status overrides)
DISK_WARN_MARGIN_GB = 5
MEM_FLOOR_GB = 16                # scheduler.nix mem_floor_gb (status overrides)
MEM_WARN_MARGIN_GB = 8
QUEUE_GROWTH_SECONDS = 5 * 60
EUR_PER_HOUR = 1.99              # Standard_F32as_v6, pay as you go
HISTORY_SECONDS = 3 * 3600
HISTORY_POINTS = HISTORY_SECONDS // STREAM_EVERY   # 5400
RANGES = (300, 900, 1800, 3600, 10800)
DEFAULT_RANGE = 1800
MAX_POINTS = 1000
JOB_ID = re.compile(r"^[A-Za-z0-9][A-Za-z0-9-]{0,63}$")
ROOT = "/srv/devbox"
JOBS_DIR = ROOT + "/jobs"
SCCACHE_DIR = ROOT + "/sccache"
GIB = 1024 ** 3
KIB_PER_GIB = 1024 * 1024
SECTOR = 512
MARK = "@@devbox "
EXIT_TIMEOUT = 124
EXIT_DEVBOX = 125
TOP_PROCS = 10
DURATION_BINS = (30, 60, 120, 300, 600, 1200, 2400)  # upper edges, seconds; the last bin is open

# The stream: a loop on the box that prints one sample every STREAM_EVERY
# seconds, from "@@devbox sample <box time>" to "@@devbox end", each part
# starting with a "@@devbox <name>" line. The /proc reads come first, right
# after the time stamp, so rates use the time they were really taken; the
# scheduler status (a slower program) comes last. The loop keeps to the
# box's clock, and a write to a closed ssh channel ends it.
STREAM_SCRIPT = (
    "d=$(readlink -f \"$(findmnt -no SOURCE " + ROOT + ")\"); d=${d##*/}; "
    "n=$(date +%s); "
    "while :; do "
    "echo \"" + MARK + "sample $(date +%s.%N)\" || exit; "
    "echo '" + MARK + "stat'; grep '^cpu' /proc/stat; "
    "echo '" + MARK + "loadavg'; cat /proc/loadavg; "
    "echo '" + MARK + "uptime'; cat /proc/uptime; "
    "echo '" + MARK + "meminfo'; cat /proc/meminfo; "
    "echo '" + MARK + "disk'; awk -v d=\"$d\" '$3==d' /proc/diskstats; "
    "df -B1 --output=size,avail " + ROOT + " | tail -n 1; "
    "echo '" + MARK + "net'; cat /proc/net/dev; "
    "for i in /sys/class/net/*; do [ -e \"$i/master\" ] && echo \"slave ${i##*/}\"; done; "
    "s=$(timeout 5 devbox-job status --json); c=$?; "
    "printf '" + MARK + "status %s\\n%s\\n' \"$c\" \"$s\"; "
    "echo '" + MARK + "end' || exit; "
    "n=$((n+" + str(STREAM_EVERY) + ")); "
    "w=$(awk -v n=\"$n\" -v t=\"$(date +%s.%N)\" 'BEGIN { printf \"%.3f\", n - t }'); "
    "case $w in -*) n=$(date +%s); w=0;; esac; "
    "sleep \"$w\"; "
    "done"
)
# ssh notices a dead connection after ServerAliveInterval * CountMax
# seconds; the stream asks for 15 s rather than the usual minute.
STREAM_OPTIONS = ["-o", "BatchMode=yes", "-o", "ConnectTimeout=10",
                  "-o", "ServerAliveInterval=5", "-o", "ServerAliveCountMax=3"]

# The details login. sccache is asked only while its server runs (asking
# would otherwise start one), with the scheduler's SCCACHE_DIR
# (jobs.job_env) so it can never talk to some other cache. The jobs part
# lists the newest job folders: "<id>\t<mtime>\t<status.json>" per line.
DETAILS_BASE = (
    "echo '" + MARK + "jobs'; "
    "(cd %s 2>/dev/null && for d in $(ls -t | head -n %d); do "
    's=$(cat "$d/status.json" 2>/dev/null) || continue; '
    'printf "%%s\\t%%s\\t%%s\\n" "$d" "$(stat -c %%Y "$d/status.json")" "$s"; '
    "done); " % (JOBS_DIR, JOB_LIMIT)
) + (
    "echo '" + MARK + "sccache'; "
    "pgrep -x sccache >/dev/null && SCCACHE_DIR=" + SCCACHE_DIR
    + " timeout 5 sccache --show-stats --stats-format=json; echo; "
)
STATS_PS = (
    "echo '" + MARK + "ps'; "
    "ps -eo pid=,cputimes=,etimes=,rss=,user:16=,args= | cut -c1-300; "
)
STATS_DU = (
    "echo '" + MARK + "du'; "
    "timeout 20 nice du -sb " + ROOT + "/slots/*/target " + SCCACHE_DIR + " 2>/dev/null; "
)
STATS_END = "echo '" + MARK + "end'"


def details_script(ps=False, du=False):
    return DETAILS_BASE + (STATS_PS if ps else "") + (STATS_DU if du else "") + STATS_END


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


# Parsers. Each takes the text of one part and returns plain values; a part
# it cannot read gives None (or an empty value), never an exception.

def split_sections(text):
    """{name: (args, body)} for each "@@devbox <name> [args]" part."""
    sections = {}
    name, args, body = None, "", []
    for line in text.splitlines():
        if line.startswith(MARK):
            if name is not None:
                sections[name] = (args, "\n".join(body))
            head = line[len(MARK):].split(None, 1)
            name = head[0] if head else ""
            args = head[1] if len(head) > 1 else ""
            body = []
        elif name is not None:
            body.append(line)
    if name is not None:
        sections[name] = (args, "\n".join(body))
    sections.pop("end", None)
    return sections


def parse_cpu(body):
    """/proc/stat cpu lines -> {"total": ticks, "cores": [ticks, ...]} where
    ticks are user nice system idle iowait irq softirq steal (guest time is
    already inside user and nice)."""
    total, cores = None, []
    for line in (body or "").splitlines():
        fields = line.split()
        if not fields or not fields[0].startswith("cpu"):
            continue
        try:
            ticks = [int(f) for f in fields[1:9]]
        except ValueError:
            continue
        if len(ticks) < 4:
            continue
        ticks += [0] * (8 - len(ticks))
        if fields[0] == "cpu":
            total = ticks
        else:
            cores.append(ticks)
    return {"total": total, "cores": cores}


def _delta(before, after):
    if not before or not after or len(before) != len(after):
        return None
    d = [a - b for a, b in zip(after, before)]
    if any(x < 0 for x in d) or sum(d) <= 0:
        return None  # counters went back: the box rebooted between polls
    return d


def cpu_split(before, after):
    """Busy, user (with nice), system (with irq, softirq and steal) and
    iowait shares, in percent, between two tick lists; None without a valid
    earlier reading."""
    d = _delta(before, after)
    if d is None:
        return None
    total = float(sum(d))
    pct = lambda v: round(100.0 * v / total, 1)  # noqa: E731
    return {"busy": pct(total - d[3] - d[4]), "user": pct(d[0] + d[1]),
            "system": pct(d[2] + d[5] + d[6] + d[7]), "iowait": pct(d[4])}


def cpu_percent(before, after):
    """Busy share (not idle, not iowait) between two tick lists, or None."""
    split = cpu_split(before, after)
    return split and split["busy"]


def core_percents(before, after):
    """Per-core busy percent (rounded to ints) or None when unknown."""
    if not before or not after or len(before) != len(after):
        return None
    out = []
    for b, a in zip(before, after):
        v = cpu_percent(b, a)
        out.append(None if v is None else int(round(v)))
    return out


def parse_loadavg(body):
    try:
        f = (body or "").split()
        return [float(f[0]), float(f[1]), float(f[2])]
    except (IndexError, ValueError):
        return None


def parse_uptime(body):
    try:
        return float((body or "").split()[0])
    except (IndexError, ValueError):
        return None


def parse_meminfo(body):
    """GiB figures from /proc/meminfo: total, free, available, buffers,
    cache (page cache plus reclaimable slab, less shmem, as free(1) and htop
    count it) and used (what is left: memory programs really hold)."""
    kb = {}
    for line in (body or "").splitlines():
        parts = line.split()
        if len(parts) >= 2 and parts[0].endswith(":"):
            try:
                kb[parts[0][:-1]] = int(parts[1])
            except ValueError:
                pass
    if "MemTotal" not in kb or "MemFree" not in kb:
        return None
    total, free = kb["MemTotal"], kb["MemFree"]
    buffers = kb.get("Buffers", 0)
    cache = kb.get("Cached", 0) + kb.get("SReclaimable", 0) - kb.get("Shmem", 0)
    used = max(total - free - buffers - cache, 0)
    available = kb.get("MemAvailable", free + buffers + cache)
    g = lambda v: round(v / KIB_PER_GIB, 2)  # noqa: E731
    return {"total": g(total), "free": g(free), "available": g(available),
            "buffers": g(buffers), "cache": g(cache + buffers), "used": g(used)}


def parse_disk(body):
    """The data disk's diskstats line and its `df` line -> cumulative bytes
    read and written, and the file system's size and free bytes."""
    out = {"read": None, "write": None, "size": None, "avail": None}
    for line in (body or "").splitlines():
        f = line.split()
        try:
            if len(f) >= 10 and not f[2].isdigit():
                out["read"] = int(f[5]) * SECTOR
                out["write"] = int(f[9]) * SECTOR
            elif len(f) == 2:
                out["size"], out["avail"] = int(f[0]), int(f[1])
        except ValueError:
            continue
    return out


def parse_netdev(body):
    """/proc/net/dev -> cumulative (rx, tx) bytes over the real interfaces:
    not lo, not the Tailscale tunnel (its traffic rides on eth0 already) and
    not a bonded VF ("slave <if>" lines), which Azure's accelerated
    networking counts on the parent too."""
    slaves, rows = set(), {}
    for line in (body or "").splitlines():
        if line.startswith("slave "):
            slaves.add(line.split()[1])
            continue
        if ":" not in line:
            continue
        name, _, rest = line.partition(":")
        f = rest.split()
        try:
            rows[name.strip()] = (int(f[0]), int(f[8]))
        except (IndexError, ValueError):
            continue
    picked = [v for k, v in rows.items()
              if k != "lo" and not k.startswith("tailscale") and k not in slaves]
    if not picked:
        return None
    return (sum(v[0] for v in picked), sum(v[1] for v in picked))


def rate(before, after, seconds):
    """Per-second rate between two counter readings; None when either is
    missing or the counter went back (a reboot or a wrap)."""
    if before is None or after is None or not seconds or seconds <= 0 or after < before:
        return None
    return (after - before) / float(seconds)


def parse_sccache(body):
    """`sccache --show-stats --stats-format=json` -> cumulative counters and
    the cache size, or None when the server was not running."""
    try:
        data = json.loads(body or "")
        stats = data["stats"]
    except (ValueError, KeyError, TypeError):
        return None

    def total(key):
        v = stats.get(key)
        if isinstance(v, dict):
            v = v.get("counts", {})
            return sum(x for x in v.values() if isinstance(x, (int, float)))
        return v if isinstance(v, (int, float)) else 0

    hits, misses = total("cache_hits"), total("cache_misses")
    size, max_size = data.get("cache_size"), data.get("max_cache_size")
    return {
        "requests": total("compile_requests"), "hits": hits, "misses": misses,
        "not_cacheable": total("requests_not_cacheable"), "errors": total("cache_errors"),
        "hit_rate": round(100.0 * hits / (hits + misses), 1) if hits + misses else None,
        "size_gb": round(size / GIB, 2) if isinstance(size, (int, float)) else None,
        "max_gb": round(max_size / GIB, 1) if isinstance(max_size, (int, float)) else None,
        "version": data.get("version"),
    }


def sccache_window(before, after):
    """Hit rate and compile requests between two samples; None after a
    server restart (the counters reset)."""
    if not before or not after:
        return None
    dh, dm = after["hits"] - before["hits"], after["misses"] - before["misses"]
    dr = after["requests"] - before["requests"]
    if dh < 0 or dm < 0 or dr < 0:
        return None
    return {"hit_rate": round(100.0 * dh / (dh + dm), 1) if dh + dm else None, "requests": dr}


def _proc_name(args):
    words = args.split()
    if not words:
        return "?"
    if words[0].startswith("["):
        return args.strip()
    name = words[0].rsplit("/", 1)[-1]
    if name == "rustc" and "--crate-name" in words:
        i = words.index("--crate-name")
        if i + 1 < len(words):
            return "rustc " + words[i + 1]
    return name


def parse_ps(body):
    """`ps -eo pid=,cputimes=,etimes=,rss=,user=,args=` -> list of
    {pid, cpu_s, age, rss (bytes), user, name, args}."""
    procs = []
    for line in (body or "").splitlines():
        f = line.split(None, 5)
        if len(f) < 5:
            continue
        try:
            pid, cpu_s, age, rss = int(f[0]), int(f[1]), int(f[2]), int(f[3]) * 1024
        except ValueError:
            continue
        args = f[5] if len(f) > 5 else ""
        procs.append({"pid": pid, "cpu_s": cpu_s, "age": age, "rss": rss, "user": f[4],
                      "name": _proc_name(args), "args": args})
    return procs


def top_procs(before, after, seconds, limit=TOP_PROCS):
    """Top processes by CPU (percent of one core over the last interval;
    lifetime average without an earlier sample) and by resident memory."""
    prev = {p["pid"]: p for p in (before or [])}
    rows = []
    for p in after or []:
        old = prev.get(p["pid"])
        if old and seconds and old["cpu_s"] <= p["cpu_s"] and old["age"] <= p["age"]:
            cpu = 100.0 * (p["cpu_s"] - old["cpu_s"]) / seconds
        else:
            span = min(p["age"], seconds) if seconds and before else p["age"]
            cpu = 100.0 * p["cpu_s"] / span if span > 0 else 0.0
        row = {k: p[k] for k in ("pid", "user", "name", "args", "rss", "age")}
        row["cpu"] = round(cpu, 1)
        rows.append(row)
    by_cpu = sorted(rows, key=lambda r: (-r["cpu"], -r["rss"]))[:limit]
    by_rss = sorted(rows, key=lambda r: (-r["rss"], -r["cpu"]))[:limit]
    return {"cpu": by_cpu, "rss": by_rss, "count": len(rows)}


def parse_du(body):
    """`du -sb` lines -> {"slots": {slot: bytes}, "sccache": bytes}."""
    slots, cache = {}, None
    for line in (body or "").splitlines():
        parts = line.split(None, 1)
        if len(parts) != 2:
            continue
        try:
            size = int(parts[0])
        except ValueError:
            continue
        path = parts[1].strip().rstrip("/")
        m = re.search(r"/slots/(\d+)/target$", path)
        if m:
            slots[m.group(1)] = size
        elif path.endswith("/sccache"):
            cache = size
    if not slots and cache is None:
        return None
    return {"slots": slots, "sccache": cache}


def job_submitted(job_id):
    """Job ids start with their UTC submit time: 20261223-201500-ab12cd34."""
    try:
        stamp = datetime.strptime(job_id[:15], "%Y%m%d-%H%M%S").replace(tzinfo=timezone.utc)
    except ValueError:
        return None
    return int(stamp.timestamp())


job_started = job_submitted  # the old name


def outcome(job):
    if job.get("state") in ("running", "queued"):
        return job["state"]
    code = job.get("exit_code")
    if code == 0:
        return "passed"
    if code == EXIT_TIMEOUT:
        return "timeout"
    if code == EXIT_DEVBOX:
        return "error"
    if code is None:
        return job.get("state") or "unknown"
    return "failed"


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
        job = {
            "id": job_id,
            "state": status.get("state"),
            "slot": status.get("slot"),
            "exit_code": status.get("exit_code"),
            "command": " ".join(a for a in argv if isinstance(a, str)),
            "base": status.get("base"),
            "submitted": job_submitted(job_id),
            "updated": mtime,
        }
        job["started"] = job["submitted"]  # until timing() knows better
        job["outcome"] = outcome(job)
        jobs.append(job)
    return jobs


def apply_timing(jobs, starts, now):
    """Fills each job's start, end, queue wait and duration. status.json is
    rewritten when a job starts and when it ends, so its mtime while running
    is the real start; `starts` remembers that across polls. A job that
    finished before the dashboard saw it run falls back to its submit time
    and is marked estimated."""
    for job in jobs:
        sub = job["submitted"]
        if job["state"] == "running":
            starts[job["id"]] = job["updated"]
        start = starts.get(job["id"])
        job["estimated"] = False
        if job["state"] == "queued":
            start = None
        elif start is None:
            start = sub
            job["estimated"] = True
        job["started"] = start
        job["ended"] = job["updated"] if job["state"] == "done" else None
        job["wait"] = (start - sub) if (start is not None and sub is not None and not job["estimated"]) else None
        if job["state"] == "queued" and sub is not None:
            job["wait"] = max(now - sub, 0)
    # A slot runs one job at a time, so an estimated job cannot have started
    # before the previous job in its slot ended: that bound is much closer
    # than the submit time when the queue was long.
    ends = collections.defaultdict(list)
    for job in jobs:
        if job["ended"] is not None and job.get("slot") is not None:
            ends[job["slot"]].append(job["ended"])
    for job in jobs:
        if job["estimated"] and job["ended"] is not None and job.get("slot") is not None:
            before = [e for e in ends[job["slot"]] if e < job["ended"]]
            if before and max(before) > job["started"]:
                job["started"] = max(before)
    for job in jobs:
        end = job["ended"] if job["ended"] is not None else now
        start = job["started"]
        job["duration"] = max(end - start, 0) if start is not None and job["state"] != "queued" else None
    return jobs


def _quantile(values, q):
    if not values:
        return None
    s = sorted(values)
    i = (len(s) - 1) * q
    lo, hi = int(math.floor(i)), int(math.ceil(i))
    return s[lo] + (s[hi] - s[lo]) * (i - lo)


def cleaning_items(cleanings, t0, t1):
    """Slot cleanings ({slot, start, end, reason, bytes, freed_bytes}; end
    None while one runs) as slot timeline items in [t0, t1]."""
    items = []
    for c in cleanings or ():
        if not isinstance(c, dict) or c.get("slot") is None or c.get("start") is None:
            continue
        end = c.get("end")
        if (end if end is not None else t1) < t0 or c["start"] > t1:
            continue
        size = c.get("freed_bytes") if c.get("freed_bytes") is not None else c.get("bytes")
        what = "clean target (%s" % (c.get("reason") or "?")
        what += ", %.1f GB)" % (size / 2.0 ** 30) if isinstance(size, (int, float)) else ")"
        items.append({"id": "clean-%s-%s" % (c["slot"], c["start"]), "slot": c["slot"], "start": c["start"],
                      "end": end, "outcome": "cleaning", "command": what, "estimated": False,
                      "kind": "cleaning"})
    return items


def box_cleanings(box):
    """Cleanings from one `devbox-job status --json`: the finished ones it
    lists and an open item for each slot cleaning now."""
    out = [c for c in (box.get("cleanings") or []) if isinstance(c, dict)]
    for s in box.get("slots") or []:
        if isinstance(s, dict) and s.get("state") == "cleaning" and s.get("cleaning_since") is not None:
            out.append({"slot": s.get("slot"), "start": s["cleaning_since"], "end": None,
                        "reason": s.get("clean_reason"), "bytes": s.get("freeing_bytes")})
    return out


def job_analytics(jobs, t0, t1, slots=8, cleanings=()):
    """Numbers for the selected range [t0, t1]: outcome counts of jobs that
    ended in it and the success rate, queue waits and durations (median and
    p95), a duration histogram, completions per bin, the slot timeline
    (jobs and slot cleanings) and the slowest jobs."""
    ended = [j for j in jobs if j.get("ended") is not None and t0 <= j["ended"] <= t1]
    counts = collections.Counter(j["outcome"] for j in ended)
    finished = sum(counts[k] for k in ("passed", "failed", "timeout", "error"))
    waits = [j["wait"] for j in jobs if j.get("wait") is not None and j["state"] != "queued"
             and j.get("started") is not None and t0 <= j["started"] <= t1]
    durations = [j["duration"] for j in ended if j.get("duration") is not None]
    hist = [0] * (len(DURATION_BINS) + 1)
    for d in durations:
        i = 0
        while i < len(DURATION_BINS) and d >= DURATION_BINS[i]:
            i += 1
        hist[i] += 1
    span = max(t1 - t0, 60)
    step = max(60, int(math.ceil(span / 60.0 / 60.0)) * 60)  # at most 60 bars
    first = int(t0 // step * step)
    bins = [{"t": t, "passed": 0, "failed": 0} for t in range(first, int(t1) + 1, step)]
    for j in ended:
        i = int((j["ended"] - first) // step)
        if 0 <= i < len(bins):
            bins[i]["passed" if j["outcome"] == "passed" else "failed"] += 1
    timeline = []
    for j in jobs:
        if j.get("slot") is None or j.get("started") is None:
            continue
        end = j["ended"] if j.get("ended") is not None else t1
        if end < t0 or j["started"] > t1:
            continue
        timeline.append({"id": j["id"], "slot": j["slot"], "start": j["started"], "end": j.get("ended"),
                         "outcome": j["outcome"], "command": j["command"], "estimated": j["estimated"]})
    timeline += cleaning_items(cleanings, t0, t1)
    done = [j for j in jobs if j.get("ended") is not None and j.get("duration") is not None]
    slowest = sorted(done, key=lambda j: -j["duration"])[:8]
    return {
        "counts": {k: counts[k] for k in ("passed", "failed", "timeout", "error")},
        "finished": finished,
        "success_rate": round(100.0 * counts["passed"] / finished, 1) if finished else None,
        "wait_p50": _quantile(waits, 0.5), "wait_p95": _quantile(waits, 0.95), "wait_n": len(waits),
        "duration_p50": _quantile(durations, 0.5), "duration_p95": _quantile(durations, 0.95),
        "histogram": {"edges": list(DURATION_BINS), "counts": hist},
        "per_bin": {"step": step, "bins": bins},
        "timeline": timeline, "slots": slots,
        "slowest": [{"id": j["id"], "command": j["command"], "duration": j["duration"],
                     "outcome": j["outcome"], "estimated": j["estimated"]} for j in slowest],
    }


MAX_KEYS = ("queue", "busy_slots")
CLEANINGS_KEPT = 500  # slot cleanings the dashboard remembers


def downsample(points, max_points):
    """Buckets consecutive points so at most `max_points` remain. A bucket
    keeps its last time, the mean of each number (the max for queue and busy
    slots, so short spikes stay visible) and the element-wise mean of lists;
    missing values are skipped, and a bucket with none stays missing."""
    if max_points <= 0 or len(points) <= max_points:
        return list(points)
    size = int(math.ceil(len(points) / float(max_points)))
    out = []
    for i in range(0, len(points), size):
        bucket = points[i:i + size]
        merged = {"t": bucket[-1]["t"]}
        for key in bucket[0]:
            if key == "t":
                continue
            values = [p.get(key) for p in bucket if p.get(key) is not None]
            if not values:
                merged[key] = None
            elif isinstance(values[0], list):
                width = max(len(v) for v in values)
                cols = []
                for c in range(width):
                    col = [v[c] for v in values if c < len(v) and v[c] is not None]
                    cols.append(int(round(sum(col) / len(col))) if col else None)
                merged[key] = cols
            elif key in MAX_KEYS:
                merged[key] = max(values)
            else:
                merged[key] = round(sum(values) / float(len(values)), 2)
        out.append(merged)
    return out


def mark_gaps(points, step, intervals=GAP_INTERVALS):
    """Puts a {"t", "gap": True} point wherever samples are missing for
    more than `intervals` steps, so the page breaks its lines there and
    nowhere else: a sample that came a little late still draws through."""
    out = []
    for p in points:
        if out and p["t"] - out[-1]["t"] > intervals * step:
            out.append({"t": round(out[-1]["t"] + step, 2), "gap": True})
        out.append(p)
    return out


def alerts(state, history, now):
    """Conditions that matter, worst first: [{level, key, text}]."""
    out = []
    vm = state.get("vm") or {}
    if vm.get("error"):
        out.append(("critical", "azure", "Azure: %s" % vm["error"]))
    stream = state.get("stream") or {}
    if state.get("box_error"):
        out.append(("critical", "ssh", state["box_error"]))
    elif stream.get("wanted") and stream.get("age") is not None and stream["age"] > GAP_INTERVALS * STREAM_EVERY:
        out.append(("critical", "ssh", "No samples from the box for %d s%s" % (
            stream["age"], ": " + stream["error"] if stream.get("error") else "")))
    elif stream.get("wanted") and stream.get("age") is None and stream.get("error"):
        out.append(("critical", "ssh", stream["error"]))
    elif state.get("jobs_error"):
        out.append(("warning", "ssh", state["jobs_error"]))
    box = state.get("box") or {}
    disk = box.get("free_disk_gb")
    disk_floor = box.get("disk_floor_gb") or DISK_FLOOR_GB
    if isinstance(disk, (int, float)):
        if disk < disk_floor:
            out.append(("critical", "disk", "Free disk %.1f GB is under the %d GB floor: the scheduler "
                        "cleans slot target dirs as slots free up" % (disk, disk_floor)))
        elif disk < disk_floor + DISK_WARN_MARGIN_GB:
            out.append(("warning", "disk", "Free disk %.1f GB: cleanup of slot target dirs starts at "
                        "%d GB" % (disk, disk_floor)))
    mem = box.get("free_mem_gb")
    floor = box.get("mem_floor_gb") or MEM_FLOOR_GB
    if isinstance(mem, (int, float)):
        if mem < floor:
            out.append(("critical", "memory", "Available memory %.1f GB is under the %d GB floor: "
                        "no new job starts" % (mem, floor)))
        elif mem < floor + MEM_WARN_MARGIN_GB:
            out.append(("warning", "memory", "Available memory %.1f GB is near the %d GB floor"
                        % (mem, floor)))
    window = [p for p in history if p.get("queue") is not None and p["t"] >= now - QUEUE_GROWTH_SECONDS - DETAILS_EVERY]
    if len(window) >= 2 and window[-1]["t"] - window[0]["t"] >= QUEUE_GROWTH_SECONDS - DETAILS_EVERY:
        first, last = window[0]["queue"], window[-1]["queue"]
        if last > first and min(p["queue"] for p in window) >= first:
            out.append(("warning", "queue", "The queue grew from %d to %d over the last %d minutes"
                        % (first, last, QUEUE_GROWTH_SECONDS // 60)))
    held = state.get("hold")
    held = hold.read(held, now) if isinstance(held, str) else ("none", None)
    if hold.active(held):
        # A hold turns the idle stop and the uptime cap off.
        out.append(("info", "hold", "The box is " + hold.describe(held, now)))
    up = state.get("uptime")
    if not hold.active(held) and isinstance(up, (int, float)) and state.get("uptime_at"):
        up += now - state["uptime_at"]
        left = MAX_UPTIME_SECONDS - up
        if left <= 30 * 60:
            out.append(("critical", "uptime", "The box stops in %d min at its %d h uptime cap; running "
                        "jobs are lost" % (max(left, 0) // 60, MAX_UPTIME_SECONDS // 3600)))
        elif left <= 60 * 60:
            out.append(("warning", "uptime", "The box reaches its %d h uptime cap in %d min"
                        % (MAX_UPTIME_SECONDS // 3600, left // 60)))
    if state.get("runs_error"):
        out.append(("info", "github", state["runs_error"]))
    rank = {"critical": 0, "warning": 1, "info": 2}
    out.sort(key=lambda a: rank[a[0]])
    return [{"level": a[0], "key": a[1], "text": a[2]} for a in out]


class Capture:
    def __init__(self):
        self.chunks = []

    def __call__(self, chunk):
        self.chunks.append(chunk)

    def text(self):
        return b"".join(self.chunks).decode("utf-8", "replace")


class SshProcess:
    """The real stream process: ssh with its stdout read line by line, its
    stderr kept (the last lines) for error messages, and no console
    window."""

    def __init__(self, argv):
        try:
            self.proc = subprocess.Popen(
                argv, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                creationflags=remote.NO_WINDOW,
            )
        except FileNotFoundError:
            raise DevboxError("ssh is not installed (or not on PATH)")
        except OSError as error:
            raise DevboxError("cannot run ssh: %s" % error)
        self.stdout = self.proc.stdout
        self._err = collections.deque(maxlen=20)
        threading.Thread(target=self._drain, daemon=True).start()

    def _drain(self):
        for line in iter(self.proc.stderr.readline, b""):
            text = line.decode("utf-8", "replace").strip()
            if text:
                self._err.append(text)

    def kill(self):
        try:
            self.proc.kill()
        except OSError:
            pass

    def wait(self):
        return self.proc.wait()

    def stderr_text(self):
        return "\n".join(self._err)


def backoff(failures):
    """Seconds to wait before reconnecting after `failures` logins in a row
    that brought no sample: 1, 2, 4, ... up to BACKOFF_MAX."""
    return min(BACKOFF_MAX, 2 ** max(failures - 1, 0)) if failures else 1


class Stream:
    """The long-lived ssh login that brings a sample every STREAM_EVERY s.

    `run()` is the thread: while `wanted`, it logs in, hands each complete
    sample's text to `on_sample(text)`, and when the login ends logs in
    again after `backoff`. `check()` (from another thread) drops a login
    that went quiet, which ends the read and so starts a reconnect."""

    def __init__(self, argv, on_sample, on_connect=lambda: None, spawn=SshProcess, clock=time.monotonic):
        self.argv = argv
        self.on_sample = on_sample
        self.on_connect = on_connect
        self.spawn = spawn
        self.clock = clock
        self.wanted = False
        self.stopping = threading.Event()
        self.lock = threading.Lock()
        self.proc = None
        self.connected = False
        self.last_line_at = None
        self.connects = 0
        self.samples = 0
        self.failures = 0
        self.error = None

    def info(self):
        with self.lock:
            return {"wanted": self.wanted, "connected": self.connected, "connects": self.connects,
                    "reconnects": max(self.connects - 1, 0), "samples": self.samples, "error": self.error}

    def set_wanted(self, wanted):
        self.wanted = bool(wanted)
        if not wanted:
            self._kill()

    def stop(self):
        self.stopping.set()
        self._kill()

    def _kill(self):
        with self.lock:
            proc = self.proc
        if proc is not None:
            proc.kill()

    def check(self):
        """Drops the login when no line came for STREAM_STALE s."""
        with self.lock:
            proc, last = self.proc, self.last_line_at
        if proc is not None and last is not None and self.clock() - last > STREAM_STALE:
            with self.lock:
                self.error = "the box sent nothing for %d s" % STREAM_STALE
            proc.kill()

    def connect_once(self):
        """One login, read until it ends. Returns the number of samples."""
        try:
            proc = self.spawn(self.argv)
        except DevboxError as error:
            with self.lock:
                self.error = str(error)
            return 0
        with self.lock:
            self.proc, self.last_line_at = proc, self.clock()
            self.connects += 1
        self.on_connect()
        got, block = 0, None
        try:
            for raw in iter(proc.stdout.readline, b""):
                with self.lock:
                    self.last_line_at = self.clock()
                line = raw.decode("utf-8", "replace").rstrip("\r\n")
                if line.startswith(MARK + "sample"):
                    block = [line]
                elif block is not None:
                    block.append(line)
                    if line == MARK + "end":
                        try:
                            self.on_sample("\n".join(block))
                        except Exception as error:  # a bad sample must not end the stream
                            with self.lock:
                                self.error = "bad sample: %s" % error
                        else:
                            got += 1
                            with self.lock:
                                self.connected, self.error = True, None
                                self.samples += 1
                        block = None
        except (OSError, ValueError):
            pass
        finally:
            proc.kill()
            code = proc.wait()
            detail = proc.stderr_text().strip().splitlines()
            with self.lock:
                self.proc, self.connected = None, False
                if not self.error:  # keep the reason check() or a bad sample gave
                    self.error = "the stats stream ended (%s)" % (detail[-1][:200] if detail else "exit %s" % code)
        return got

    def run(self):
        while not self.stopping.is_set():
            if not self.wanted:
                self.failures = 0
                self.stopping.wait(0.5)
                continue
            got = self.connect_once()
            if self.stopping.is_set():
                break
            self.failures = 0 if got else self.failures + 1
            self.stopping.wait(backoff(self.failures))


class Collector:
    """Gathers the dashboard's state. The stream thread feeds
    `on_sample(text)`; `poll(now)` refreshes the slower parts that are due;
    `snapshot(range, points)` is a cheap read of the cache for the page."""

    def __init__(self, cfg, deps, gh=run_gh, wall=time.time, spawn=SshProcess, clock=time.monotonic):
        self.cfg = cfg
        self.deps = deps
        self.gh = gh
        self.wall = wall
        self.azure = azure.Azure(cfg, deps.opener, clock=deps.clock)
        self.box = remote.Remote(cfg.get("tailscale_host"), deps)
        argv = ["ssh", *STREAM_OPTIONS, self.box.target, shlex.join(["sh", "-c", STREAM_SCRIPT])]
        self.stream = Stream(argv, self.on_sample, on_connect=self._stream_connected, spawn=spawn, clock=clock)
        self.lock = threading.Lock()
        self.state = {
            "vm": {"name": cfg.get("vm_name"), "power": None, "error": None},
            "box": None, "box_error": None,
            "jobs": [], "jobs_error": None,
            "runs": [], "runs_error": None,
            "cpu": None, "mem": None, "disk": None, "net": None, "sccache": None,
            "sizes": None, "procs": None, "uptime": None, "uptime_at": None, "cleanings": [],
            "hold": None,
            "idle_stop_seconds": IDLE_STOP_SECONDS, "max_uptime_seconds": MAX_UPTIME_SECONDS,
            "eur_per_hour": EUR_PER_HOUR, "disk_floor_gb": DISK_FLOOR_GB,
            "sample_every": STREAM_EVERY, "updated": None,
        }
        self._slow_at = None
        self._details_at = None
        self._ps_at = None
        self._du_at = None
        self._prev = {}       # the stream's last raw counters, for rates
        self._sc = {}         # sccache samples and the latest window, from details
        self._ps = {}         # the last ps sample, for per-process CPU
        self._starts = {}     # job id -> real start time
        self._last_sample = None  # wall time the last sample arrived
        self.history = collections.deque(maxlen=HISTORY_POINTS)

    def snapshot(self, span=DEFAULT_RANGE, points=600):
        with self.lock:
            state = dict(self.state)
            history = list(self.history)
            last = self._last_sample
        now = self.wall()
        span = span if span in RANGES else DEFAULT_RANGE
        points = max(30, min(int(points or 600), MAX_POINTS))
        t0 = now - span
        window = [p for p in history if p["t"] >= t0]
        slots = len((state.get("box") or {}).get("slots") or []) or 8
        step = STREAM_EVERY * max(1, int(math.ceil(len(window) / float(points)))) if window else STREAM_EVERY
        stream = self.stream.info()
        stream["last"] = history[-1]["t"] if history else None
        stream["age"] = round(now - last, 1) if last is not None else None
        stream["live"] = bool(stream["connected"] and stream["age"] is not None
                              and stream["age"] <= GAP_INTERVALS * STREAM_EVERY)
        state.update(
            range=span, now=int(now), step=step, stream=stream,
            history=mark_gaps(downsample(window, points), step),
            analytics=job_analytics(state["jobs"], t0, now, slots, state.get("cleanings")),
            history_points=len(history),
        )
        state["alerts"] = alerts(state, history, now)
        return json.loads(json.dumps(state))

    def _set(self, **values):
        with self.lock:
            self.state.update(values)
            self.state["updated"] = int(self.wall())

    def _merge_cleanings(self, latest):
        """Keeps slot cleanings across samples (the box lists only its last
        few): one per (slot, start), the newest copy winning, oldest first."""
        with self.lock:
            known = {(c["slot"], c["start"]): c for c in self.state.get("cleanings") or []}
        # A cleaning that was open in an older sample and is gone now ended.
        for key, c in list(known.items()):
            if c.get("end") is None and key not in {(x["slot"], x["start"]) for x in latest}:
                known[key] = dict(c, end=c["start"])
        for c in latest:
            known[(c["slot"], c["start"])] = c
        return sorted(known.values(), key=lambda c: c["start"])[-CLEANINGS_KEPT:]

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
        try:
            # The raw tag: alerts() reads it against the time it runs at.
            held = self.azure.tags().get(hold.TAG)
        except DevboxError:
            held = None  # before the tag permission is applied
        self._set(vm=vm, hold=held)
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

    # The stream

    def _stream_connected(self):
        # Counters from before a reconnect would average over the outage.
        with self.lock:
            self._prev = {}

    def on_sample(self, text):
        """One stream sample: "@@devbox sample <box time>" then the parts."""
        first = text.split("\n", 1)[0]
        try:
            t = float(first[len(MARK):].split()[1])
        except (IndexError, ValueError):
            raise ValueError("the sample has no time stamp")
        sections = split_sections(text)
        if "stat" not in sections:
            raise ValueError("the box sent no CPU numbers")
        point = self._read_stats(sections, t)
        args, body = sections.get("status", ("", ""))
        try:
            code = int(args)
        except ValueError:
            code = None
        try:
            if code != 0:
                raise DevboxError("devbox-job status failed (exit %s)" % code)
            box = json.loads(body)
            if not isinstance(box, dict):
                raise ValueError("devbox-job status sent no object")
            slots = box.get("slots") or []
            point["busy_slots"] = sum(1 for s in slots if isinstance(s, dict) and s.get("job"))
            point["queue"] = len(box.get("queue") or [])
            if isinstance(box.get("free_disk_gb"), (int, float)):
                point["disk_free"] = box["free_disk_gb"]
            extra = {"disk_floor_gb": box["disk_floor_gb"]} if isinstance(box.get("disk_floor_gb"), (int, float)) else {}
            extra["cleanings"] = self._merge_cleanings(box_cleanings(box))
            self._set(box=box, box_error=None, **extra)
        except (DevboxError, ValueError) as error:
            self._set(box=None, box_error=str(error))
        self._record(point)

    def _read_stats(self, sections, t):
        with self.lock:
            prev = dict(self._prev)
        dt = t - prev["t"] if "t" in prev else None
        body = lambda name: sections.get(name, ("", ""))[1]  # noqa: E731
        cpu_raw = parse_cpu(body("stat"))
        split = cpu_split(prev.get("cpu"), cpu_raw["total"])
        cores = core_percents(prev.get("cores"), cpu_raw["cores"])
        load = parse_loadavg(body("loadavg"))
        cpu = {"percent": split and split["busy"], "user": split and split["user"],
               "system": split and split["system"], "iowait": split and split["iowait"],
               "cores": len(cpu_raw["cores"]) or None, "per_core": cores,
               "load1": load and load[0], "load5": load and load[1], "load15": load and load[2]}
        mem = parse_meminfo(body("meminfo"))
        disk_raw = parse_disk(body("disk"))
        disk = {"read": rate(prev.get("disk_read"), disk_raw["read"], dt),
                "write": rate(prev.get("disk_write"), disk_raw["write"], dt),
                "size_gb": disk_raw["size"] and round(disk_raw["size"] / GIB, 1),
                "free_gb": disk_raw["avail"] and round(disk_raw["avail"] / GIB, 1)}
        net_raw = parse_netdev(body("net"))
        net = {"rx": rate(prev.get("net") and prev["net"][0], net_raw and net_raw[0], dt),
               "tx": rate(prev.get("net") and prev["net"][1], net_raw and net_raw[1], dt)}
        uptime = parse_uptime(body("uptime"))
        self._set(cpu=cpu, mem=mem, disk=disk, net=net, uptime=uptime, uptime_at=int(t))
        with self.lock:
            self._prev = dict(t=t, cpu=cpu_raw["total"], cores=cpu_raw["cores"], disk_read=disk_raw["read"],
                              disk_write=disk_raw["write"], net=net_raw)
            self._last_sample = self.wall()
            sc = dict(self._sc.get("point") or {})
        r = lambda v, n=1: None if v is None else round(v, n)  # noqa: E731
        point = {
            "t": round(t, 2), "cpu": cpu["percent"], "cpu_user": cpu["user"], "cpu_system": cpu["system"],
            "cpu_iowait": cpu["iowait"], "cores": cores, "load1": cpu["load1"],
            "mem_used": mem and mem["used"], "mem_cache": mem and mem["cache"],
            "mem_free": mem and mem["free"], "mem_avail": mem and mem["available"],
            "disk_free": disk["free_gb"], "disk_read": r(disk["read"], 0), "disk_write": r(disk["write"], 0),
            "net_rx": r(net["rx"], 0), "net_tx": r(net["tx"], 0),
        }
        point.update(sc)  # the latest sccache window, held until the next details poll
        return point

    def _record(self, point):
        for key in POINT_KEYS:
            point.setdefault(key, None)
        with self.lock:
            self.history.append(point)

    # The slower parts

    def poll_details(self, now):
        """Jobs, sccache and, when due, ps and du, in one ssh login."""
        t = self.wall()
        want_ps = self._ps_at is None or now - self._ps_at >= PS_EVERY
        want_du = self._du_at is None or now - self._du_at >= DU_EVERY
        try:
            sections = split_sections(self._ssh_text(["sh", "-c", details_script(ps=want_ps, du=want_du)]))
        except DevboxError as error:
            self._set(jobs_error=str(error))
            return
        body = lambda name: sections.get(name, ("", ""))[1]  # noqa: E731
        jobs = apply_timing(parse_jobs(body("jobs")), self._starts, int(t))
        keep = {j["id"] for j in jobs}
        self._starts = {k: v for k, v in self._starts.items() if k in keep}
        values = dict(jobs=jobs, jobs_error=None)
        sc = parse_sccache(body("sccache"))
        # Hit rate over about a minute: one sample holds too few compiles.
        samples = self._sc.setdefault("samples", collections.deque())
        while samples and t - samples[0][0] > SCCACHE_WINDOW + DETAILS_EVERY / 2.0:
            samples.popleft()
        oldest = samples[0] if samples else None
        win = sccache_window(oldest and oldest[1], sc)
        if sc:
            samples.append((t, sc))
            sc["window"] = win
        else:
            samples.clear()
        values["sccache"] = sc
        with self.lock:
            self._sc["point"] = {
                "sc_hit_rate": win and win["hit_rate"],
                "sc_requests": None if not win or not oldest or t <= oldest[0]
                else round(win["requests"] / (t - oldest[0]), 2),
                "sc_size": sc and sc["size_gb"],
            }
        if want_ps and "ps" in sections:
            procs = parse_ps(body("ps"))
            ps_dt = t - self._ps["t"] if "t" in self._ps else None
            top = top_procs(self._ps.get("procs"), procs, ps_dt)
            top["at"] = int(t)
            values["procs"] = top
            self._ps = {"procs": procs, "t": t}
            self._ps_at = now
        if want_du and "du" in sections:
            sizes = parse_du(body("du"))
            if sizes:
                sizes["at"] = int(t)
                values["sizes"] = sizes
            self._du_at = now
        self._set(**values)

    def poll_cloud(self, now):
        if self._slow_at is None or now - self._slow_at >= SLOW_EVERY:
            self._slow_at = now
            self.poll_power()
            self.poll_runs()
        power = self.state["vm"]["power"]
        if power is not None:  # unknown (an Azure error) keeps what runs
            self.stream.set_wanted(power == "running")
            if power != "running":
                self._forget()

    def poll_box(self, now):
        self.stream.check()
        if self.state["vm"]["power"] != "running":
            return
        if self._details_at is None or now - self._details_at >= DETAILS_EVERY:
            self._details_at = now
            self.poll_details(now)

    def poll(self, now):
        """Everything due, in this thread (tests; `serve` uses threads)."""
        self.poll_cloud(now)
        self.poll_box(now)

    def _forget(self):
        with self.lock:
            self._prev = {}
            self._sc = {}
            self._ps = {}
            self._last_sample = None
        self._ps_at = self._du_at = None
        self._set(box=None, box_error=None, cpu=None, net=None, procs=None, uptime=None, uptime_at=None)

    def log(self, job_id):
        if not JOB_ID.match(job_id or ""):
            raise DevboxError("bad job id")
        return self._ssh_text(["tail", "-c", str(LOG_BYTES), "%s/%s/log" % (JOBS_DIR, job_id)])


POINT_KEYS = ("cpu", "cpu_user", "cpu_system", "cpu_iowait", "cores", "load1", "mem_used", "mem_cache",
              "mem_free", "mem_avail", "disk_free", "disk_read", "disk_write", "net_rx", "net_tx",
              "sc_hit_rate", "sc_requests", "sc_size", "busy_slots", "queue")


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
            query = urllib.parse.parse_qs(url.query)
            if url.path == "/":
                self._send(200, PAGE.read_bytes(), "text/html; charset=utf-8")
            elif url.path == "/api/state":
                try:
                    span = int(query.get("range", [DEFAULT_RANGE])[0])
                    points = int(query.get("points", [600])[0])
                except ValueError:
                    span, points = DEFAULT_RANGE, 600
                self._send(200, json.dumps(collector.snapshot(span, points)).encode(), "application/json")
            elif url.path == "/api/log":
                job_id = query.get("id", [""])[0]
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

    def loop(poll):
        while not stop.is_set():
            try:
                poll(time.monotonic())
            except Exception as error:  # keep the page alive whatever happens
                collector._set(box_error="dashboard error: %s" % error)
            stop.wait(1)

    # Three threads, so neither a slow `gh` nor a slow ssh login holds up
    # the stream that feeds the charts.
    threading.Thread(target=collector.stream.run, daemon=True).start()
    threading.Thread(target=loop, args=(collector.poll_cloud,), daemon=True).start()
    threading.Thread(target=loop, args=(collector.poll_box,), daemon=True).start()
    try:
        server = ThreadingHTTPServer(("127.0.0.1", port), make_handler(collector))
    except OSError as error:
        collector.stream.stop()
        raise DevboxError("cannot listen on 127.0.0.1:%d: %s" % (port, error))
    deps.err.write("devbox: dashboard at http://127.0.0.1:%d (ctrl+c to stop)\n" % port)
    deps.err.flush()
    try:
        server.serve_forever()
    finally:
        stop.set()
        collector.stream.stop()
        server.server_close()
    return 0
