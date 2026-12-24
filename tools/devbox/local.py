"""The local fallback: one slot per machine, `CARGO_BUILD_JOBS=2`, and a
live memory check. It refuses to start with less than 8 GB free and stops
the command if free memory drops under 4 GB while it runs. It never runs
more than one build at a time: other callers wait for the slot."""

import contextlib
import ctypes
import os
import re
import signal
import subprocess
import sys
import tempfile
from pathlib import Path

from . import DEVBOX_ERROR
from .remote import NO_WINDOW, join, start_streaming

CARGO_JOBS = "2"
START_FLOOR_GB = 8.0
RUN_FLOOR_GB = 4.0


def free_memory_gb():
    """Memory available to new processes, in GB."""
    if sys.platform == "win32":
        class Status(ctypes.Structure):
            _fields_ = [
                ("dwLength", ctypes.c_ulong),
                ("dwMemoryLoad", ctypes.c_ulong),
                ("ullTotalPhys", ctypes.c_ulonglong),
                ("ullAvailPhys", ctypes.c_ulonglong),
                ("ullTotalPageFile", ctypes.c_ulonglong),
                ("ullAvailPageFile", ctypes.c_ulonglong),
                ("ullTotalVirtual", ctypes.c_ulonglong),
                ("ullAvailVirtual", ctypes.c_ulonglong),
                ("ullAvailExtendedVirtual", ctypes.c_ulonglong),
            ]

        status = Status()
        status.dwLength = ctypes.sizeof(Status)
        ctypes.windll.kernel32.GlobalMemoryStatusEx(ctypes.byref(status))
        return status.ullAvailPhys / 2**30
    if sys.platform == "darwin":
        text = subprocess.run(["vm_stat"], stdout=subprocess.PIPE, check=True).stdout.decode()
        page = int(re.search(r"page size of (\d+) bytes", text).group(1))
        pages = 0
        for name in ("Pages free", "Pages inactive", "Pages speculative"):
            found = re.search(name + r":\s+(\d+)", text)
            if found:
                pages += int(found.group(1))
        return pages * page / 2**30
    with open("/proc/meminfo", encoding="ascii") as meminfo:
        for line in meminfo:
            if line.startswith("MemAvailable:"):
                return int(line.split()[1]) / 2**20
    return 0.0


def lock_path():
    return Path(tempfile.gettempdir()) / "h7-devbox-local.lock"


@contextlib.contextmanager
def slot_lock(deps):
    """Hold the machine's one local slot. The OS drops the lock if this
    process dies, so a crash never leaves the slot taken."""
    handle = open(str(lock_path()), "a+b")
    try:
        waiting = False
        while True:
            try:
                if sys.platform == "win32":
                    import msvcrt

                    handle.seek(0)
                    msvcrt.locking(handle.fileno(), msvcrt.LK_NBLCK, 1)
                else:
                    import fcntl

                    fcntl.flock(handle.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
                break
            except OSError:
                if not waiting:
                    deps.err.write("devbox: waiting for the local build slot\n")
                    deps.err.flush()
                    waiting = True
                deps.sleep(1)
        yield
    finally:
        handle.close()


def kill_tree(proc):
    if sys.platform == "win32":
        subprocess.run(
            ["taskkill", "/T", "/F", "/PID", str(proc.pid)],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            creationflags=NO_WINDOW,
        )
    else:
        try:
            os.killpg(proc.pid, signal.SIGKILL)
        except OSError:
            pass
    proc.wait()


def run_local(command, deps):
    def write(chunk):
        deps.out.write(chunk)
        deps.out.flush()

    with slot_lock(deps):
        free = deps.free_memory_gb()
        if free < START_FLOOR_GB:
            deps.err.write("devbox: not running locally: %.1f GB free, %d GB needed. "
                           "Push and let CI build instead.\n" % (free, START_FLOOR_GB))
            return DEVBOX_ERROR
        env = dict(os.environ)
        env["CARGO_BUILD_JOBS"] = CARGO_JOBS
        try:
            proc, readers = start_streaming(command, write, env=env, new_group=True)
        except OSError as error:
            deps.err.write("devbox: cannot run %s: %s\n" % (command[0], error))
            return DEVBOX_ERROR
        try:
            while True:
                try:
                    code = proc.wait(timeout=deps.poll_interval)
                    break
                except subprocess.TimeoutExpired:
                    pass
                free = deps.free_memory_gb()
                if free < RUN_FLOOR_GB:
                    kill_tree(proc)
                    join(readers)
                    deps.err.write("devbox: stopped the local build: free memory fell to %.1f GB "
                                   "(under %d GB)\n" % (free, RUN_FLOOR_GB))
                    return DEVBOX_ERROR
        except BaseException:
            # Ctrl+C does not reach the child (own session, no console), so
            # stop it here, before the slot is released.
            kill_tree(proc)
            join(readers)
            deps.err.write("devbox: interrupted; stopped the local build\n")
            deps.err.flush()
            raise
        join(readers)
        return code
