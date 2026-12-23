"""Scheduler config (/etc/devbox/scheduler.json) and the box layout."""

import json
import os
from dataclasses import dataclass
from pathlib import Path

CONFIG_PATH = Path("/etc/devbox/scheduler.json")
BACKENDS = ("cargo", "justrust")
MIRROR_URL = "https://github.com/hkfe/h7"

DEFAULTS = {
    "slots": 8,
    "jobs_per_slot": 6,
    "mem_floor_gb": 16,
    "timeout_secs": 3600,
    "sccache_max_gb": 100,
    "disk_floor_gb": 80,
    "backend": "cargo",
}


@dataclass(frozen=True)
class Config:
    slots: int
    jobs_per_slot: int
    mem_floor_gb: int
    timeout_secs: int
    sccache_max_gb: int
    disk_floor_gb: int
    backend: str

    def __post_init__(self):
        for key in ("slots", "jobs_per_slot", "timeout_secs"):
            value = getattr(self, key)
            if type(value) is not int or value < 1:
                raise ValueError(f"{key} must be a positive integer, got {value!r}")
        for key in ("mem_floor_gb", "sccache_max_gb", "disk_floor_gb"):
            value = getattr(self, key)
            if type(value) is not int or value < 0:
                raise ValueError(f"{key} must be a non-negative integer, got {value!r}")
        if self.backend not in BACKENDS:
            raise ValueError(f"backend must be one of {', '.join(BACKENDS)}, got {self.backend!r}")


def load_config(path=None):
    """Reads the config file over the defaults. A missing file gives the
    defaults; unknown keys are ignored; bad values raise ValueError."""
    path = Path(path or os.environ.get("DEVBOX_CONFIG") or CONFIG_PATH)
    values = dict(DEFAULTS)
    if path.exists():
        data = json.loads(path.read_text(encoding="utf-8"))
        if not isinstance(data, dict):
            raise ValueError(f"{path}: expected a JSON object")
        values.update({k: v for k, v in data.items() if k in DEFAULTS})
    return Config(**values)


@dataclass(frozen=True)
class Paths:
    """Where things live on the box. `root` is the data disk
    (/srv/devbox); `run` is the runtime dir (/run/devbox)."""

    root: Path
    run: Path

    @classmethod
    def from_env(cls, env=None):
        env = os.environ if env is None else env
        return cls(
            root=Path(env.get("DEVBOX_ROOT") or "/srv/devbox"),
            run=Path(env.get("DEVBOX_RUN") or "/run/devbox"),
        )

    @property
    def mirror(self):
        return self.root / "mirror.git"

    @property
    def slots(self):
        return self.root / "slots"

    def slot_src(self, n):
        return self.slots / str(n) / "src"

    def slot_target(self, n):
        return self.slots / str(n) / "target"

    @property
    def sccache(self):
        return self.root / "sccache"

    @property
    def jobs(self):
        return self.root / "jobs"

    def job_dir(self, job_id):
        return self.jobs / job_id

    @property
    def incoming(self):
        """Where `devbox-job run --bundle-stdin` drops a bundle before the
        scheduler moves it into the job dir."""
        return self.root / "incoming"

    @property
    def socket(self):
        return self.run / "scheduler.sock"

    @property
    def idle_since(self):
        return self.run / "idle_since"

    def ensure(self):
        for d in (self.root, self.slots, self.sccache, self.jobs, self.incoming, self.run):
            d.mkdir(parents=True, exist_ok=True)
