#!/usr/bin/env python3
"""The plugin registry: builds and checks ``plugin-registry/index.json``.

    python scripts/registry.py build   # write plugin-registry/index.json
    python scripts/registry.py check   # fail if anything is off (CI)

Every plugin lives here, H7's defaults too. Each ``plugin-registry/<name>/`` holds ``init.luau``, any other files, and a
``plugin.toml``::

    name = "sparkle"
    version = "0.1.0"
    description = "Text that glints"
    author = "you"
    requires = ["motion"]
    min_h7 = "0.2.0"
    default = true       # optional: H7 ships it and seeds it

``check`` fails when the index is stale, a manifest is wrong, a name is
taken, dependencies do not resolve or form a cycle, or a default needs a
plugin that is not a default. h7-server embeds and seeds exactly the
``default = true`` plugins (its ``build.rs`` reads these manifests);
``cargo test -p h7-server --test registry`` checks that, and that every
Luau file loads.

Standard library only (Python 3.11+, for ``tomllib``).
"""

from __future__ import annotations

import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
REGISTRY = "plugin-registry"
sys.path.insert(0, str(ROOT / "tools"))

from h7pkg import core  # noqa: E402

KEYS = {"name", "version", "description", "author", "requires", "min_h7"}
# Keys a manifest may leave out.
OPTIONAL = {"permissions", "default"}
# What a plugin may ask the user for; H7 reads them from init.luau's
# `--! permissions: model` line, so the two must agree.
PERMISSIONS = {"model", "presence"}
EMBED = re.compile(r'include_(?:str|bytes)!\(\s*"([^"]*(?:\.luau|plugin\.toml))"')
HEADER = re.compile(r"^\s*--!\s*permissions:(.*)$", re.MULTILINE)


def load(root: Path) -> tuple[dict, list[str]]:
    """The index the registry folder makes, and every problem found."""
    try:
        import tomllib
    except ImportError:
        sys.exit("scripts/registry.py needs Python 3.11 or later (tomllib)")
    registry = root / REGISTRY
    problems: list[str] = []
    plugins: dict[str, dict] = {}
    seen: dict[str, str] = {}
    for folder in sorted(p for p in registry.iterdir() if p.is_dir()):
        where = f"{REGISTRY}/{folder.name}"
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
            problems.append(f"{where}: the name is taken by {REGISTRY}/{seen[folder.name.lower()]}")
        seen[folder.name.lower()] = folder.name
        default = manifest.get("default", False)
        if not isinstance(default, bool):
            problems.append(f"{where}/plugin.toml: default is not true or false")
            default = False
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
        if default:
            plugins[folder.name]["default"] = True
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
    for name, entry in plugins.items():
        for dep in entry["requires"]:
            if dep == name:
                problems.append(f"{REGISTRY}/{name}: requires itself")
            elif dep not in plugins:
                problems.append(f"{REGISTRY}/{name}: requires {dep}, which is not in the registry")
            elif entry.get("default") and not plugins[dep].get("default"):
                # H7 seeds the defaults without the registry.
                problems.append(f"{REGISTRY}/{name}: a default, requires {dep}, which is not a default")
    # Cycles, by depth-first search.
    state: dict[str, str] = {}

    def visit(name: str, path: list[str]) -> None:
        if state.get(name) == "done" or name not in plugins:
            return
        if state.get(name) == "open":
            cycle = path[path.index(name) :] + [name]
            problems.append(f"{REGISTRY}: a dependency cycle: " + " -> ".join(cycle))
            return
        state[name] = "open"
        for dep in plugins[name]["requires"]:
            if dep != name:
                visit(dep, path + [name])
        state[name] = "done"

    for name in sorted(plugins):
        visit(name, [])
    return problems


def embedding_problems(root: Path) -> list[str]:
    """h7-server embeds and seeds the defaults from the manifests: its
    build script reads ``default = true`` from ``plugin-registry``, and
    nothing else may list or embed default plugins by hand."""
    problems = []
    server = root / "crates/h7-server"
    build = server / "build.rs"
    if not build.is_file() or f'"{REGISTRY}"' not in build.read_text(encoding="utf-8"):
        problems.append(f"crates/h7-server/build.rs: does not embed the defaults from {REGISTRY}/")
    seed = server / "src/seed.rs"
    if 'include!(concat!(env!("OUT_DIR"), "/defaults.rs"))' not in seed.read_text(encoding="utf-8"):
        problems.append("crates/h7-server/src/seed.rs: does not seed the defaults build.rs embeds")
    # builtin.luau is H7's own commands, not a plugin.
    for rs in sorted((server / "src").rglob("*.rs")):
        for path in EMBED.findall(rs.read_text(encoding="utf-8")):
            if path != "builtin.luau":
                rel = rs.relative_to(root).as_posix()
                problems.append(f"{rel}: embeds {path} by hand; mark the plugin default = true instead")
    return problems


def render(index: dict) -> str:
    return json.dumps(index, indent=2, sort_keys=True) + "\n"


def main(argv: list[str], root: Path = ROOT) -> int:
    if argv not in (["build"], ["check"]):
        print("usage: python scripts/registry.py build|check", file=sys.stderr)
        return 2
    index, problems = load(root)
    problems += embedding_problems(root)
    path = root / REGISTRY / "index.json"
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
        problems.append(f"{REGISTRY}/index.json is out of date: run python scripts/registry.py build")
    if problems:
        print("\n".join(problems), file=sys.stderr)
        return 1
    print(f"registry ok: {len(index['plugins'])} plugins")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
