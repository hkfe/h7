#!/usr/bin/env python3
"""The plugin registry: builds and checks ``plugin-registry/index.json``.

    python scripts/registry.py build   # write plugin-registry/index.json
    python scripts/registry.py check   # fail if anything is off (CI)
    python scripts/registry.py bump    # the defaults' versions to H7's, then build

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
taken, dependencies do not resolve or form a cycle, a default needs a
plugin that is not a default, or a default's ``version`` is not H7's (the
workspace version in ``Cargo.toml``): the defaults ship with H7, so they
follow its version. ``bump`` sets the defaults' ``version`` and ``min_h7``
to H7's and rebuilds the index. h7-server embeds and seeds exactly the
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
OPTIONAL = {"permissions", "run", "default"}
# What a plugin may ask the user for; H7 reads them from init.luau's
# `--! permissions: model` line, so the two must agree.
PERMISSIONS = {"model", "presence", "run", "agents", "bypass", "sessions"}
EMBED = re.compile(r'include_(?:str|bytes)!\(\s*"([^"]*(?:\.luau|plugin\.toml))"')
HEADER = re.compile(r"^\s*--!\s*permissions:(.*)$", re.MULTILINE)
# The programs a plugin with the `run` permission runs: `--! run: gh, git`.
RUN_HEADER = re.compile(r"^\s*--!\s*run:(.*)$", re.MULTILINE)
PROGRAM = re.compile(r"^[A-Za-z0-9_][A-Za-z0-9_.-]{0,63}$")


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
        problems += run_problems(folder, manifest, where)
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


def run_problems(folder: Path, manifest: dict, where: str) -> list[str]:
    """``run = ["gh", "git"]``: bare program names, given exactly when the
    ``run`` permission is, matching init.luau's ``--! run:`` line."""
    wanted = manifest.get("run", [])
    asks = "run" in (manifest.get("permissions") or [])
    if not isinstance(wanted, list) or not all(isinstance(p, str) for p in wanted):
        return [f"{where}/plugin.toml: run is not a list of program names"]
    problems = [f"{where}/plugin.toml: run: {p!r} is not a bare program name" for p in wanted if not PROGRAM.match(p)]
    if asks and not wanted:
        problems.append(f"{where}/plugin.toml: the run permission needs run = [the programs]")
    if wanted and not asks:
        problems.append(f"{where}/plugin.toml: run needs the run permission")
    try:
        code = (folder / "init.luau").read_text(encoding="utf-8")
    except (OSError, UnicodeDecodeError):
        return problems
    header = {p for line in RUN_HEADER.findall(code) for p in re.split(r"[,\s]+", line) if p}
    if header != set(wanted):
        problems.append(
            f"{where}: plugin.toml's run {sorted(wanted)} does not match init.luau's --! run line {sorted(header)}"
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


def h7_version(root: Path) -> str | None:
    """The workspace version in ``Cargo.toml``: H7's version."""
    import tomllib

    try:
        cargo = tomllib.loads((root / "Cargo.toml").read_text(encoding="utf-8"))
    except (OSError, ValueError, UnicodeDecodeError):
        return None
    version = cargo.get("workspace", {}).get("package", {}).get("version")
    return version if isinstance(version, str) else None


def version_problems(root: Path, index: dict) -> list[str]:
    """A default ships with H7, so its version is H7's."""
    version = h7_version(root)
    if version is None:
        return ["Cargo.toml: no [workspace.package] version"]
    return [
        f"{REGISTRY}/{name}/plugin.toml: a default, version {entry['version']} is not"
        f" H7's {version} (Cargo.toml): run python scripts/registry.py bump"
        for name, entry in sorted(index["plugins"].items())
        if entry.get("default") and entry["version"] != version
    ]


VERSION_LINE = re.compile(r'^(\s*(?:version|min_h7)\s*=\s*)"[^"]*"', re.MULTILINE)


def bump(root: Path) -> list[str]:
    """Sets every default's ``version`` and ``min_h7`` to H7's; what changed."""
    version = h7_version(root)
    if version is None:
        sys.exit("Cargo.toml: no [workspace.package] version")
    index, _ = load(root)
    changed = []
    for name, entry in sorted(index["plugins"].items()):
        if not entry.get("default"):
            continue
        path = root / REGISTRY / name / "plugin.toml"
        text = path.read_text(encoding="utf-8")
        new = VERSION_LINE.sub(lambda m: f'{m.group(1)}"{version}"', text)
        if new != text:
            path.write_text(new, encoding="utf-8", newline="\n")
            changed.append(f"{name} {entry['version']} -> {version}")
    return changed


def render(index: dict) -> str:
    return json.dumps(index, indent=2, sort_keys=True) + "\n"


def main(argv: list[str], root: Path = ROOT) -> int:
    if argv not in (["build"], ["check"], ["bump"]):
        print("usage: python scripts/registry.py build|check|bump", file=sys.stderr)
        return 2
    if argv == ["bump"]:
        for line in bump(root):
            print(f"bumped {line}")
        argv = ["build"]
    index, problems = load(root)
    problems += embedding_problems(root)
    problems += version_problems(root, index)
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
