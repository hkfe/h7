"""Disk cleanup: when free disk is under the floor, remove slot target
dirs, least recently used first, skipping slots that are building.
sccache trims itself to SCCACHE_CACHE_SIZE, which jobs set. Finished
job dirs lose their bundle and patch, and old ones are pruned."""

import json
import shutil


def ensure_disk(paths, slot_count, floor_gb, busy, disk_reader):
    """Returns the slots whose target dir was removed, in order."""
    removed = []
    if disk_reader(paths.root) >= floor_gb:
        return removed
    candidates = []
    for n in range(slot_count):
        target = paths.slot_target(n)
        if n in busy or not target.exists():
            continue
        candidates.append((target.stat().st_mtime, n))
    for _mtime, n in sorted(candidates):
        shutil.rmtree(paths.slot_target(n), ignore_errors=True)
        removed.append(n)
        if disk_reader(paths.root) >= floor_gb:
            break
    return removed


JOBS_KEPT = 200
JOB_MAX_AGE_SECS = 7 * 24 * 3600


def drop_job_inputs(job_dir):
    """A finished job no longer needs its bundle and patch."""
    for name in ("bundle", "patch"):
        try:
            (job_dir / name).unlink()
        except FileNotFoundError:
            pass


def prune_jobs(paths, now, keep=JOBS_KEPT, max_age_secs=JOB_MAX_AGE_SECS):
    """Removes finished job dirs older than max_age_secs, and the oldest
    beyond the newest `keep`. Jobs that are not done stay. Returns the
    removed job ids."""
    done = []
    for status in paths.jobs.glob("*/status.json"):
        try:
            data = json.loads(status.read_text(encoding="utf-8"))
            mtime = status.stat().st_mtime
        except (OSError, ValueError):
            continue
        if data.get("state") == "done":
            done.append((mtime, status.parent))
    done.sort(reverse=True)
    removed = []
    for i, (mtime, job_dir) in enumerate(done):
        if i >= keep or now - mtime > max_age_secs:
            shutil.rmtree(job_dir, ignore_errors=True)
            removed.append(job_dir.name)
    return removed
