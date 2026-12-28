"""Disk cleanup. Everything here runs in a worker thread while no job can
start, so the set of busy slots cannot grow underneath it.

- Watermarks: when free disk is under the floor, idle slots' target dirs
  go, least recently used first, until free disk is back at the target.
- Size cap: an idle slot whose target dir is over the cap goes even when
  the disk is fine.
- Emergency: under a third of the floor, every idle target dir goes.
- Temp: old top-level entries in /tmp that the scheduler's user owns go.
- Busy slots are never touched, and no running job is ever killed. The
  size check measures them too, so the scheduler can clean them between
  jobs (server.py); a slot it is cleaning is skipped here.

sccache trims itself to SCCACHE_CACHE_SIZE, which jobs set. Finished job
dirs lose their bundle and patch, and old ones are pruned."""

import json
import os
import secrets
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


def remove_tree(path, progress=None):
    """Deletes the tree at path, bottom up, and returns the bytes on disk
    it held. progress, a one-item list, holds the bytes freed so far.
    Symlinks go, never what they point at. Whatever cannot be removed is
    left; a missing tree frees nothing."""
    path = os.fspath(path)
    freed = 0

    def count(st):
        nonlocal freed
        freed += _disk_bytes(st)
        if progress is not None:
            progress[0] = freed

    try:
        top = os.lstat(path)
    except OSError:
        return 0
    if not stat.S_ISDIR(top.st_mode):
        try:
            os.unlink(path)
            count(top)
        except OSError:
            pass
        return freed
    for root, dirs, files in os.walk(path, topdown=False):
        for name in files + [d for d in dirs if os.path.islink(os.path.join(root, d))]:
            entry = os.path.join(root, name)
            try:
                st = os.lstat(entry)
                os.unlink(entry)
                count(st)
            except OSError:
                continue
        for name in dirs:
            entry = os.path.join(root, name)
            try:
                st = os.lstat(entry)
                if stat.S_ISDIR(st.st_mode):
                    os.rmdir(entry)
                    count(st)
            except OSError:
                continue
    try:
        os.rmdir(path)
        count(top)
    except OSError:
        pass
    return freed


def move_target_aside(paths, n, now):
    """Renames slot n's target dir into the trash dir, which is instant,
    and returns where it went; None when the slot has no target dir. The
    caller deletes it later."""
    target = paths.slot_target(n)
    if not os.path.lexists(target):
        return None
    paths.trash.mkdir(parents=True, exist_ok=True)
    aside = paths.trash / f"slot{n}-{int(now)}-{secrets.token_hex(3)}"
    os.rename(target, aside)
    return aside


def measure_targets(paths, slot_count, skip=(), sizer=None):
    """{slot: bytes} for every slot with a target dir, busy or not, except
    those in skip."""
    sizer = sizer or dir_size_bytes
    sizes = {}
    for n in range(slot_count):
        if n in skip:
            continue
        target = paths.slot_target(n)
        if target.is_dir():
            sizes[n] = sizer(target)
    return sizes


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


def ensure_disk(paths, slot_count, floor_gb, target_gb, busy, disk_reader, emergency=False, freed=None):
    """The watermarks. Nothing happens while free disk is at or above
    floor_gb. Under it, idle target dirs are removed, least recently used
    first, until free disk is at least target_gb or none is left. In an
    emergency every idle target dir goes. Returns the removed slots; the
    bytes each held go into the freed dict when one is given."""
    removed = []
    if not emergency and disk_reader(paths.root) >= floor_gb:
        return removed
    for n in idle_targets(paths, slot_count, busy):
        size = _remove_target(paths, n)
        if freed is not None:
            freed[n] = size
        removed.append(n)
        if not emergency and disk_reader(paths.root) >= target_gb:
            break
    return removed


def _remove_target(paths, n):
    target = paths.slot_target(n)
    size = remove_tree(target)
    shutil.rmtree(target, ignore_errors=True)  # anything remove_tree left
    return size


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
    """What one cleanup did. removed lists (what, reason) pairs.
    target_bytes is what the removed target dirs held. sizes has every
    measured slot's target size when the size check ran, and
    oversized_busy the busy slots over the cap, which are left alone."""

    free_before: float
    free_after: float = 0.0
    removed: list = field(default_factory=list)
    tmp_bytes: int = 0
    target_bytes: int = 0
    pruned: list = field(default_factory=list)
    sizes: dict = field(default_factory=dict)
    oversized_busy: list = field(default_factory=list)

    @property
    def freed_gb(self):
        """What cleanup deleted. Running jobs can fill the disk as fast as
        cleanup empties it, so the rise in free disk is used only when it
        is larger than the bytes counted."""
        rise = max(self.free_after - self.free_before, 0.0)
        return max(rise, self.target_bytes / GB) + self.tmp_bytes / GB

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
    cleaning=(),
):
    """One cleanup pass: the size check (when due), the watermarks, temp
    entries (when due) and old job dirs. Temp entries touched since
    busy_since (when the oldest running job started) stay, as they may be
    that job's. Slots in cleaning are being cleaned by the scheduler and
    are left alone. Returns a Report."""
    report = Report(free_before=disk_reader(paths.root))
    busy = set(busy) | set(cleaning)
    if size_check and not emergency:
        report.sizes = measure_targets(paths, config.slots, skip=set(cleaning))
        cap = config.slot_target_max_gb * GB
        for n, size in sorted(report.sizes.items()):
            if config.slot_target_max_gb <= 0 or size <= cap:
                continue
            if n in busy:
                report.oversized_busy.append(n)
                continue
            report.target_bytes += _remove_target(paths, n)
            report.sizes[n] = 0
            report.removed.append((f"slot {n} target", "size cap"))
    why = "emergency" if emergency else "low disk"
    freed = {}
    for n in ensure_disk(
        paths, config.slots, config.disk_floor_gb, config.disk_target_gb, busy, disk_reader, emergency, freed
    ):
        report.removed.append((f"slot {n} target", why))
        report.target_bytes += freed.get(n, 0)
        if n in report.sizes:
            report.sizes[n] = 0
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
