"""Create a plugin, run its tests and refresh its Luau definitions."""

from __future__ import annotations

import os
import shutil
import subprocess
from pathlib import Path

from . import core, templates

# Keep in step with RESERVED in server/h7-manifest/src/lib.rs.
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
    target = Path(directory) / name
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
    target = Path(path) / ".h7-types" / source.name
    target.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(source, target)
    return target


def run_tests(server: str | None, path: str) -> tuple[int, list[str]]:
    if not server:
        raise core.Failure("h7 plugin test needs H7_SERVER set to the h7-server executable")
    done = subprocess.run(
        [server, "plugin-test", path],
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        encoding="utf-8",
        errors="replace",
        creationflags=subprocess.CREATE_NO_WINDOW if os.name == "nt" else 0,
    )
    return done.returncode, done.stdout.splitlines()
