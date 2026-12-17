#!/usr/bin/env python3
"""The plugin registry: builds and checks ``registry/index.json``.

    python scripts/registry.py build   # write registry/index.json
    python scripts/registry.py check   # fail if anything is off (CI)

Each ``registry/<name>/`` holds ``init.luau``, any other files, and a
``plugin.toml``::

    name = "sparkle"
    version = "0.1.0"
    description = "Text that glints"
    author = "you"
    requires = ["motion"]
    min_h7 = "0.2.0"

``check`` fails when the index is stale, a manifest is wrong, a name is
taken (by another plugin, or a default plugin H7 ships), or dependencies
do not resolve or form a cycle. That every Luau file loads is checked by
``cargo test -p h7-server --test registry``.

Standard library only (Python 3.11+, for ``tomllib``).
"""

from __future__ import annotations

import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "tools"))

from h7pkg import core  # noqa: E402

KEYS = {"name", "version", "description", "author", "requires", "min_h7"}
# Keys a manifest may leave out.
OPTIONAL = {"permissions"}
# What a plugin may ask the user for; H7 reads them from init.luau's
# `--! permissions: model` line, so the two must agree.
PERMISSIONS = {"model", "presence"}
HEADER = re.compile(r"^\s*--!\s*permissions:(.*)$", re.MULTILINE)


def defaults_in_seed(root: Path) -> list[str]:
    """The default plugins' names, as ``seed.rs`` lists them."""
    text = (root / "crates/h7-server/src/seed.rs").read_text(encoding="utf-8")
    block = text[text.index("pub const DEFAULTS") :]
    block = block[: block.index("];")]
    return re.findall(r'name:\s*"([^"]+)"', block)


def load(root: Path) -> tuple[dict, list[str]]:
    """The index the registry folder makes, and every problem found."""
    try:
        import tomllib
    except ImportError:
        sys.exit("scripts/registry.py needs Python 3.11 or later (tomllib)")
    registry = root / "registry"
    problems: list[str] = []
    plugins: dict[str, dict] = {}
    seen: dict[str, str] = {}
    for folder in sorted(p for p in registry.iterdir() if p.is_dir()):
        where = f"registry/{folder.name}"
        manifest_path = folder / "plugin.toml"
        if not manifest_path.is_file():
            problems.append(f"{where}: no plugin.toml")
            continue
        if not (folder / "init.luau").is_file():
            problems.append(f"{where}: no init.luau")
        try:
            manifest = tomllib.loads(manifest_path.read_text(encoding="utf-8"))
        except (ValueError, UnicodeDecodeError) as e:
            problems.append(f"{where}/plugin.toml: {e}")
            continue
        for key in sorted(KEYS - set(manifest)):
            problems.append(f"{where}/plugin.toml: missing {key}")
        for key in sorted(set(manifest) - KEYS - OPTIONAL):
            problems.append(f"{where}/plugin.toml: unknown key {key}")
        name = manifest.get("name")
        if name != folder.name:
            problems.append(f"{where}/plugin.toml: name {name!r} is not the folder's name")
        if not core.NAME.match(folder.name):
            problems.append(f"{where}: a name is lowercase letters, digits and -, up to 40")
        if folder.name.lower() in seen:
            problems.append(f"{where}: the name is taken by registry/{seen[folder.name.lower()]}")
        seen[folder.name.lower()] = folder.name
        if folder.name in core.DEFAULT_NAMES:
            problems.append(f"{where}: {folder.name} is a default plugin H7 ships")
        for key in ("version", "min_h7"):
            if not core.VERSION.match(str(manifest.get(key, ""))):
                problems.append(f"{where}/plugin.toml: {key} is not MAJOR.MINOR.PATCH")
        requires = manifest.get("requires", [])
        if not isinstance(requires, list) or not all(isinstance(r, str) for r in requires):
            problems.append(f"{where}/plugin.toml: requires is not a list of names")
            requires = []
        for key in ("description", "author"):
            if not isinstance(manifest.get(key), str) or not manifest.get(key, "").strip():
                problems.append(f"{where}/plugin.toml: {key} is empty")
        problems += permission_problems(folder, manifest.get("permissions", []), where)
        files = core.read_dir(folder)
        for rel in files:
            if any(part.startswith(".") or part == "__pycache__" for part in rel.split("/")):
                problems.append(f"{where}/{rel}: hidden or generated files do not belong here")
        plugins[folder.name] = {
            "version": str(manifest.get("version", "")),
            "description": str(manifest.get("description", "")),
            "author": str(manifest.get("author", "")),
            "requires": list(requires),
            "min_h7": str(manifest.get("min_h7", "")),
            "files": sorted(files),
            "hash": core.hash_files(files),
        }
    problems += dependency_problems(plugins)
    return {"format": core.INDEX_FORMAT, "plugins": plugins}, problems


def permission_problems(folder: Path, wanted: object, where: str) -> list[str]:
    if not isinstance(wanted, list) or not all(isinstance(p, str) for p in wanted):
        return [f"{where}/plugin.toml: permissions is not a list of names"]
    problems = [f"{where}/plugin.toml: unknown permission {p}" for p in wanted if p not in PERMISSIONS]
    try:
        code = (folder / "init.luau").read_text(encoding="utf-8")
    except (OSError, UnicodeDecodeError):
        return problems
    header = {p for line in HEADER.findall(code) for p in re.split(r"[,\s]+", line) if p}
    if header != set(wanted):
        problems.append(
            f"{where}: plugin.toml's permissions {sorted(wanted)} do not match"
            f" init.luau's --! permissions line {sorted(header)}"
        )
    return problems


def dependency_problems(plugins: dict[str, dict]) -> list[str]:
    problems = []
    known = set(plugins) | set(core.DEFAULT_NAMES)
    for name, entry in plugins.items():
        for dep in entry["requires"]:
            if dep == name:
                problems.append(f"registry/{name}: requires itself")
            elif dep not in known:
                problems.append(f"registry/{name}: requires {dep}, which is neither in the registry nor a default")
    # Cycles, by depth-first search.
    state: dict[str, str] = {}

    def visit(name: str, path: list[str]) -> None:
        if state.get(name) == "done" or name not in plugins:
            return
        if state.get(name) == "open":
            cycle = path[path.index(name) :] + [name]
            problems.append("registry: a dependency cycle: " + " -> ".join(cycle))
            return
        state[name] = "open"
        for dep in plugins[name]["requires"]:
            if dep != name:
                visit(dep, path + [name])
        state[name] = "done"

    for name in sorted(plugins):
        visit(name, [])
    return problems


def render(index: dict) -> str:
    return json.dumps(index, indent=2, sort_keys=True) + "\n"


def main(argv: list[str], root: Path = ROOT) -> int:
    if argv not in (["build"], ["check"]):
        print("usage: python scripts/registry.py build|check", file=sys.stderr)
        return 2
    index, problems = load(root)
    seeded = defaults_in_seed(root)
    if sorted(seeded) != sorted(core.DEFAULT_NAMES):
        problems.append(
            f"tools/h7pkg/core.py DEFAULT_NAMES {sorted(core.DEFAULT_NAMES)} differ from"
            f" seed.rs {sorted(seeded)}"
        )
    path = root / "registry" / "index.json"
    if argv == ["build"]:
        if problems:
            print("\n".join(problems), file=sys.stderr)
            return 1
        path.write_text(render(index), encoding="utf-8", newline="\n")
        print(f"wrote {path.relative_to(root).as_posix()}: {len(index['plugins'])} plugins")
        return 0
    try:
        current = path.read_text(encoding="utf-8").replace("\r\n", "\n")
    except FileNotFoundError:
        current = ""
    if current != render(index):
        problems.append("registry/index.json is out of date: run python scripts/registry.py build")
    if problems:
        print("\n".join(problems), file=sys.stderr)
        return 1
    print(f"registry ok: {len(index['plugins'])} plugins")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
