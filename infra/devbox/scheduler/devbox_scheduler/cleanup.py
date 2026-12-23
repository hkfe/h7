"""Disk cleanup: when free disk is under the floor, remove slot target
dirs, least recently used first, skipping slots that are building.
sccache trims itself to SCCACHE_CACHE_SIZE, which jobs set."""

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
