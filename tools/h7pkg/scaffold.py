"""Run a plugin's tests, check it or create one (h7-server does these), and
refresh its Luau definitions."""

from __future__ import annotations

import os
import shutil
import subprocess
from pathlib import Path

from . import core

def copy_types(home: Path, path: str) -> Path:
    source = home / "types" / "h7.d.luau"
    if not source.is_file():
        raise core.Failure(f"missing {source}: start H7 once; the server installs it")
    root = Path(path)
    folder = root / ".h7-types"
    if folder.is_symlink() or (folder.exists() and folder.resolve().parent != root.resolve()):
        raise core.Failure(f"{folder} is a link; remove it and run this again")
    folder.mkdir(parents=True, exist_ok=True)
    target = folder / source.name
    # A new file renamed over the old one: never writes through a link.
    temp = folder / f".{source.name}.{os.getpid()}.tmp"
    try:
        shutil.copyfile(source, temp)
        os.replace(temp, target)
    finally:
        if temp.exists():
            temp.unlink()
    return target


def run_tests(
    server: str | None, path: str, update: bool = False, pattern: str | None = None
) -> tuple[int, list[str]]:
    flags = ["--update"] if update else []
    if pattern is not None:
        flags += ["-k", pattern]
    return run_server(server, "test", ["plugin-test", *as_paths([path]), *flags])


def as_paths(paths: list[str]) -> list[str]:
    """A path that looks like an option is a path: ``./-x``."""
    return [os.path.join(".", p) if p.startswith("-") else p for p in paths]


def run_server(server: str | None, verb: str, args: list[str]) -> tuple[int, list[str]]:
    """``h7 plugin <verb>``: ``h7-server <args>``, its output and exit code
    passed through."""
    if not server:
        raise core.Failure(f"h7 plugin {verb} needs H7_SERVER set to the h7-server executable")
    done = subprocess.run(
        [server, *args],
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        encoding="utf-8",
        errors="replace",
        creationflags=subprocess.CREATE_NO_WINDOW if os.name == "nt" else 0,
    )
    return done.returncode, done.stdout.splitlines()
