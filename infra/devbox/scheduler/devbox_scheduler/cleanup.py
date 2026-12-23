"""Disk cleanup. Everything here runs in a worker thread while no job can
start, so the set of busy slots cannot grow underneath it.

- Watermarks: when free disk is under the floor, idle slots' target dirs
  go, least recently used first, until free disk is back at the target.
- Size cap: an idle slot whose target dir is over the cap goes even when
  the disk is fine.
- Emergency: under a third of the floor, every idle target dir goes.
- Temp: old top-level entries in /tmp that the scheduler's user owns go.
- Busy slots are never touched, and no running job is ever killed.

sccache trims itself to SCCACHE_CACHE_SIZE, which jobs set. Finished job
dirs lose their bundle and patch, and old ones are pruned."""

import json
import os
import shutil
import stat
from dataclasses import dataclass, field

GB = 1024**3


def _disk_bytes(st):
    blocks = getattr(st, "st_blocks", None)
    return blocks * 512 if blocks is not None else st.st_size


def dir_size_bytes(path):
    """Bytes on disk under path (st_blocks * 512). Symlinks are not
    followed and unreadable entries are skipped."""
    total = 0
    stack = [os.fspath(path)]
    while stack:
        try:
            with os.scandir(stack.pop()) as it:
                for entry in it:
                    try:
                        total += _disk_bytes(entry.stat(follow_symlinks=False))
                        if entry.is_dir(follow_symlinks=False):
                            stack.append(entry.path)
                    except OSError:
                        continue
        except OSError:
            continue
    return total


def idle_targets(paths, slot_count, busy):
    """Idle slots that have a target dir, least recently used first."""
    found = []
    for n in range(slot_count):
        if n in busy:
            continue
        try:
            found.append((paths.slot_target(n).stat().st_mtime, n))
        except OSError:
            continue
    return [n for _mtime, n in sorted(found)]


def ensure_disk(paths, slot_count, floor_gb, target_gb, busy, disk_reader, emergency=False):
    """The watermarks. Nothing happens while free disk is at or above
    floor_gb. Under it, idle target dirs are removed, least recently used
    first, until free disk is at least target_gb or none is left. In an
    emergency every idle target dir goes. Returns the removed slots."""
    removed = []
    if not emergency and disk_reader(paths.root) >= floor_gb:
        return removed
    for n in idle_targets(paths, slot_count, busy):
        shutil.rmtree(paths.slot_target(n), ignore_errors=True)
        removed.append(n)
        if not emergency and disk_reader(paths.root) >= target_gb:
            break
    return removed


def oversized_targets(paths, slot_count, busy, max_gb, sizer=None):
    """Idle slots whose target dir is bigger than max_gb, as (slot, bytes).
    A cap of 0 turns this off."""
    if max_gb <= 0:
        return []
    sizer = sizer or dir_size_bytes
    found = []
    for n in idle_targets(paths, slot_count, busy):
        size = sizer(paths.slot_target(n))
        if size > max_gb * GB:
            found.append((n, size))
    return found


def _is_recent(path, cutoff):
    """Whether anything in the tree at path (the root included) was
    modified at or after cutoff, and its size on disk. Stops at the first
    recent entry. Symlinks are not followed. Anything that cannot be read,
    and any socket (someone may be listening on it), counts as recent, so
    the entry is kept."""
    try:
        st = os.lstat(path)
    except OSError:
        return True, 0
    if st.st_mtime >= cutoff or stat.S_ISSOCK(st.st_mode):
        return True, 0
    size = _disk_bytes(st)
    if not stat.S_ISDIR(st.st_mode):
        return False, size
    stack = [os.fspath(path)]
    while stack:
        try:
            with os.scandir(stack.pop()) as it:
                for entry in it:
                    st = entry.stat(follow_symlinks=False)
                    if st.st_mtime >= cutoff or stat.S_ISSOCK(st.st_mode):
                        return True, 0
                    size += _disk_bytes(st)
                    if stat.S_ISDIR(st.st_mode):
                        stack.append(entry.path)
        except OSError:
            return True, 0
    return False, size


def clean_tmp(tmp_dir, cutoff, uid, keep=()):
    """Removes top-level entries in tmp_dir that uid owns and where nothing
    in the tree was modified at or after cutoff (a time). Entries that are,
    or hold, a path in keep stay. Returns (name, bytes) for each removed
    entry. Without a uid (Windows) it does nothing."""
    if uid is None:
        return []
    root = os.path.realpath(tmp_dir)
    kept = {os.path.realpath(k) for k in keep}
    removed = []
    try:
        names = sorted(os.listdir(root))
    except OSError:
        return removed
    for name in names:
        path = os.path.join(root, name)
        if any(k == path or k.startswith(path + os.sep) for k in kept):
            continue
        try:
            st = os.lstat(path)
        except OSError:
            continue
        if st.st_uid != uid:
            continue
        recent, size = _is_recent(path, cutoff)
        if recent:
            continue
        try:
            if stat.S_ISDIR(st.st_mode):
                # rmtree removes symlinks inside the tree, never what they
                # point at.
                shutil.rmtree(path)
            else:
                os.unlink(path)  # a symlink goes, not its target
        except OSError:
            if os.path.lexists(path):
                continue  # partly removed at most; try again next time
        removed.append((name, size))
    return removed


@dataclass
class Report:
    """What one cleanup did. removed lists (what, reason) pairs."""

    free_before: float
    free_after: float = 0.0
    removed: list = field(default_factory=list)
    tmp_bytes: int = 0
    pruned: list = field(default_factory=list)

    @property
    def freed_gb(self):
        return max(self.free_after - self.free_before, 0.0) + self.tmp_bytes / GB

    @property
    def reason(self):
        reasons = []
        for _what, why in self.removed:
            if why not in reasons:
                reasons.append(why)
        return ", ".join(reasons)


def run_cleanup(
    paths,
    config,
    busy,
    disk_reader,
    now,
    *,
    uid,
    emergency=False,
    size_check=False,
    tmp=False,
    prune=False,
    keep=(),
    busy_since=None,
):
    """One cleanup pass: the size cap (when due), the watermarks, temp
    entries (when due) and old job dirs. Temp entries touched since
    busy_since (when the oldest running job started) stay, as they may be
    that job's. Returns a Report."""
    report = Report(free_before=disk_reader(paths.root))
    if size_check and not emergency:
        for n, _size in oversized_targets(paths, config.slots, busy, config.slot_target_max_gb):
            shutil.rmtree(paths.slot_target(n), ignore_errors=True)
            report.removed.append((f"slot {n} target", "size cap"))
    why = "emergency" if emergency else "low disk"
    for n in ensure_disk(
        paths, config.slots, config.disk_floor_gb, config.disk_target_gb, busy, disk_reader, emergency
    ):
        report.removed.append((f"slot {n} target", why))
    if tmp or emergency:
        cutoff = now - config.tmp_max_age_hours * 3600
        if busy_since is not None:
            cutoff = min(cutoff, busy_since)
        for name, size in clean_tmp(paths.tmp, cutoff, uid, keep):
            report.removed.append((os.path.join(os.fspath(paths.tmp), name), "emergency" if emergency else "old temp"))
            report.tmp_bytes += size
    if prune:
        report.pruned = prune_jobs(paths, now)
    report.free_after = disk_reader(paths.root)
    return report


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
