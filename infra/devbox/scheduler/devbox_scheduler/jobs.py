"""What a job is and how it runs: the request, the setup steps (mirror,
checkout, bundle, patch), the build environment and the process runner."""

import asyncio
import base64
import binascii
import os
import re
import secrets
import signal
import stat
import subprocess
import time
from dataclasses import dataclass, field
from pathlib import Path

from .config import BACKENDS, MIRROR_URL

EXIT_TIMEOUT = 124
EXIT_DEVBOX = 125
# The job stopped because the box went away under it: Azure is evicting the
# Spot VM, or the box stopped or the scheduler restarted while it ran. The
# client starts the box again and re-submits the job. 75 is EX_TEMPFAIL.
# `devbox-job` also prints EVICTED_LINE last, so a command that itself exits
# 75 is not taken for an eviction.
EXIT_EVICTED = 75
EVICTED_LINE = "devbox: evicted"

_JOB_ID = re.compile(r"^[A-Za-z0-9][A-Za-z0-9-]{0,63}$")
_BASE = re.compile(r"^[A-Za-z0-9._/][A-Za-z0-9._/-]{0,199}$")


def new_job_id(clock=time.time):
    stamp = time.strftime("%Y%m%d-%H%M%S", time.gmtime(clock()))
    return f"{stamp}-{secrets.token_hex(4)}"


def valid_job_id(job_id):
    return bool(_JOB_ID.match(job_id or ""))


@dataclass
class JobRequest:
    base: str
    argv: list
    backend: str = None
    timeout: int = None
    patch: str = None  # base64 of a `git diff` patch
    bundle_path: str = None
    _patch: bytes = field(default=None, init=False, repr=False, compare=False)

    def __post_init__(self):
        if (
            not isinstance(self.base, str)
            or not _BASE.match(self.base)
            or not _BASE.match(base_rev(self.base))  # `origin/-x` must not reach git as -x
            or ".." in self.base
        ):
            raise ValueError(f"bad --base {self.base!r}")
        if not isinstance(self.argv, list) or not self.argv or not all(isinstance(a, str) for a in self.argv):
            raise ValueError("the command is empty")
        if self.backend is not None and self.backend not in BACKENDS:
            raise ValueError(f"backend must be one of {', '.join(BACKENDS)}")
        if self.timeout is not None and (type(self.timeout) is not int or self.timeout < 1):
            raise ValueError("timeout must be a positive number of seconds")
        if self.patch is not None:
            try:
                self._patch = base64.b64decode(self.patch, validate=True)
            except (binascii.Error, ValueError, TypeError):
                raise ValueError("--patch is not valid base64") from None

    @classmethod
    def from_dict(cls, data):
        keys = ("base", "argv", "backend", "timeout", "patch", "bundle_path")
        return cls(**{k: data.get(k) for k in keys})

    def patch_bytes(self):
        return self._patch


def backend_command(argv, backend):
    """With the justrust backend, `cargo ...` runs as `justrust ...`."""
    if backend == "justrust" and argv and argv[0] == "cargo":
        return ["justrust", *argv[1:]]
    return list(argv)


def job_env(base_env, paths, slot, config):
    env = dict(base_env)
    env.update(
        CARGO_TARGET_DIR=str(paths.slot_target(slot)),
        RUSTC_WRAPPER="sccache",
        SCCACHE_DIR=str(paths.sccache),
        SCCACHE_CACHE_SIZE=f"{config.sccache_max_gb}G",
        CARGO_BUILD_JOBS=str(config.jobs_per_slot),
    )
    return env


def base_rev(base):
    """The slot checkout mirrors the remote's branches as local ones, so
    `origin/x` means `x`."""
    return base[len("origin/"):] if base.startswith("origin/") else base


def mirror_create_steps(paths):
    return [["git", "clone", "--mirror", "--quiet", MIRROR_URL, str(paths.mirror)]]


def mirror_steps(paths):
    if not paths.mirror.exists():
        return mirror_create_steps(paths)
    return [["git", "-C", str(paths.mirror), "fetch", "--quiet", "--prune", "origin"]]


STALE_LOCK_SECS = 5 * 60

# What git prints when a repository, not the network or the request, is
# broken: empty or truncated objects and refs, a bad index, stale locks.
_CORRUPT = re.compile(
    r"is empty|bad object|corrupt|badRefContent|reference broken|invalid index-pack output"
    r"|unable to read|loose object|inflate|bad index file|index file smaller"
    r"|not a git repository|did not send all necessary objects|\.lock': File exists",
    re.IGNORECASE,
)


def looks_corrupt(output):
    return bool(_CORRUPT.search(output or ""))


def heal_git_dir(git_dir, now=None, lock_age=STALE_LOCK_SECS):
    """Removes what a crash mid-write leaves in a git dir: empty files under
    objects/ and refs/ (an empty loose object or ref file is never valid),
    and *.lock files older than lock_age seconds, there or at the top.
    Returns the removed paths."""
    git_dir = Path(git_dir)
    now = time.time() if now is None else now
    candidates = [p for p in git_dir.glob("*.lock")]
    for sub in ("objects", "refs"):
        top = git_dir / sub
        if top.is_dir():
            candidates.extend(top.rglob("*"))
    removed = []
    for path in candidates:
        try:
            st = path.lstat()
            if not stat.S_ISREG(st.st_mode):
                continue
            if path.suffix == ".lock":
                broken = now - st.st_mtime > lock_age
            else:
                broken = st.st_size == 0
            if broken:
                path.unlink()
                removed.append(path)
        except OSError:
            continue
    return removed


def slot_steps(paths, slot, job_dir, base, bundle, patch):
    """Brings the slot checkout to `base` plus the bundle and patch."""
    src = str(paths.slot_src(slot))
    mirror = str(paths.mirror)
    steps = []
    if not (paths.slot_src(slot) / ".git").exists():
        steps.append(["git", "clone", "--quiet", "--no-checkout", mirror, src])
    steps.append(
        [
            "git", "-C", src, "fetch", "--quiet", "--force", "--prune", "--update-head-ok", mirror,
            "+refs/heads/*:refs/heads/*", "+refs/tags/*:refs/tags/*",
        ]
    )
    if bundle:
        steps.append(["git", "-C", src, "bundle", "unbundle", str(job_dir / "bundle")])
    steps.append(["git", "-C", src, "checkout", "--quiet", "--force", "--detach", base_rev(base)])
    steps.append(["git", "-C", src, "clean", "-ffdxq"])
    if patch:
        steps.append(["git", "-C", src, "apply", "--whitespace=nowarn", str(job_dir / "patch")])
    return steps


def _signal_group(proc, sig):
    try:
        if hasattr(os, "killpg"):
            os.killpg(proc.pid, sig)
        else:
            proc.kill()
    except (ProcessLookupError, PermissionError):
        pass


class ProcessRunner:
    """Runs one command in a new process group with stdout and stderr
    going to the job log. On timeout the whole group gets SIGTERM, then
    SIGKILL after `kill_grace` seconds, and the result is 124."""

    def __init__(self, kill_grace=5.0):
        self.kill_grace = kill_grace

    async def run(self, argv, *, cwd, env, log, timeout):
        with open(log, "ab") as out:
            try:
                proc = await asyncio.create_subprocess_exec(
                    *argv,
                    cwd=cwd,
                    env=env,
                    stdin=subprocess.DEVNULL,
                    stdout=out,
                    stderr=subprocess.STDOUT,
                    start_new_session=True,
                )
            except OSError as e:
                out.write(f"devbox: cannot run {argv[0]}: {e}\n".encode())
                return EXIT_DEVBOX
        try:
            code = await asyncio.wait_for(proc.wait(), timeout)
        except asyncio.TimeoutError:
            _signal_group(proc, signal.SIGTERM)
            try:
                await asyncio.wait_for(proc.wait(), self.kill_grace)
            except asyncio.TimeoutError:
                pass
            # Children that ignored SIGTERM, or outlived the leader.
            _signal_group(proc, getattr(signal, "SIGKILL", signal.SIGTERM))
            await proc.wait()
            return EXIT_TIMEOUT
        return 128 - code if code < 0 else code
