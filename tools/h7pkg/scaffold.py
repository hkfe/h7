"""Create a plugin, run its tests and refresh its Luau definitions."""

from __future__ import annotations

import os
import shutil
import subprocess
from pathlib import Path

from . import core, templates

# RESERVED in server/h7-manifest/src/lib.rs; its tests (fixtures.rs) check
# that the two are the same.
RESERVED = {
    "allowed", "disabled", "dev", "h7", "core", "plugins", "registry",
    "settings", "lock", "builtin", "channel", "manager-core", "claude",
}


def new(name: str, directory: str, template: str, editor: str | None) -> Path:
    if not core.NAME.fullmatch(name):
        raise core.Failure(
            f"invalid plugin name {name!r}: start with a lowercase letter and use"
            " at most 40 lowercase letters, digits and dashes"
        )
    if name in RESERVED:
        raise core.Failure(f"plugin name {name!r} is reserved by H7")
    parent = Path(directory)
    target = parent / name
    if target.is_symlink() or (target.exists() and target.resolve().parent != parent.resolve()):
        raise core.Failure(f"{target} is a link; make the plugin in a real folder")
    # On a case-insensitive disk, `Foo` would pass for `foo`.
    if target.exists() and name not in os.listdir(parent):
        raise core.Failure(f"{target} exists with a different case")
    target.mkdir(parents=True, exist_ok=True)
    if any(target.iterdir()):
        raise core.Failure(f"{target} is not empty")
    for rel, text in templates.files(name, template, editor).items():
        path = target / rel
        path.parent.mkdir(exist_ok=True)
        with path.open("x", encoding="utf-8", newline="\n") as f:
            f.write(text)
    return target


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
    return run_server(server, "test", [path], flags)


def run_server(
    server: str | None, verb: str, paths: list[str], flags: list[str] | None = None
) -> tuple[int, list[str]]:
    """``h7 plugin <verb>``: ``h7-server plugin-<verb> <paths> <flags>``, its
    output and exit code passed through."""
    if not server:
        raise core.Failure(f"h7 plugin {verb} needs H7_SERVER set to the h7-server executable")
    # A path that looks like an option is a path: `./-x`.
    paths = [os.path.join(".", p) if p.startswith("-") else p for p in paths]
    done = subprocess.run(
        [server, f"plugin-{verb}", *paths, *(flags or [])],
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        encoding="utf-8",
        errors="replace",
        creationflags=subprocess.CREATE_NO_WINDOW if os.name == "nt" else 0,
    )
    return done.returncode, done.stdout.splitlines()
