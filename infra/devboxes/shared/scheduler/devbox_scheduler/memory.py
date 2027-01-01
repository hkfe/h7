"""Free memory and free disk readers. The scheduler takes them as
injected callables so tests can stand in for them."""

import shutil
from pathlib import Path

GB = 1024**3


def free_memory_gb(meminfo=Path("/proc/meminfo")):
    """MemAvailable from /proc/meminfo, in GB."""
    with open(meminfo, encoding="ascii") as f:
        for line in f:
            if line.startswith("MemAvailable:"):
                kb = int(line.split()[1])
                return kb * 1024 / GB
    raise ValueError(f"{meminfo}: no MemAvailable line")


def free_disk_gb(path):
    return shutil.disk_usage(path).free / GB
