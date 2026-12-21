#!/usr/bin/env python3
"""Check ``plugins/registry.toml`` and build ``plugins/index.json`` from it.

    python devtools/registry/build_index.py check
    python devtools/registry/build_index.py build [--out PATH]

Every plugin lives in ``plugins/<name>/``; its ``plugin.toml`` is the
author's. ``plugins/registry.toml`` holds what the author does not set, one
table per plugin::

    [plugins.git]
    tier = "official"        # or "community" (required)
    default = true           # H7 ships and seeds it; official only
    verified = false         # a maintainer checked the publisher; community only
    [plugins.git.yanked]
    "0.3.0" = "the reason"

``check`` fails when the file does not follow that schema, when a folder
has no entry or an entry no folder, when a folder's ``plugin.toml`` is
missing or named for another folder, when a manifest's own ``default``
disagrees with the registry's (manifests still carry it), or when a default
requires a plugin that is not a default.

``build`` checks, then writes the index (``plugins/index.json`` unless
``--out`` names another path): each plugin's version, manifest fields,
tier (``verified`` for a verified community plugin), default, yanked
versions, files and content hash (the hash ``h7-server`` seeds with). The
signature fields stay null until publishing signs them (M9.3). The index
is generated, never edited by hand.

The frozen v1 indexes (``plugin-registry/index.json`` and
``index.v2.json``) are left alone: 0.4 clients read them until 0.6.0.

Standard library only (Python 3.11+, for ``tomllib``).
"""

from __future__ import annotations

import json
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools"))

from h7pkg import core  # noqa: E402

PLUGINS = "plugins"
REGISTRY = f"{PLUGINS}/registry.toml"
#: index.json's format: 1 and 2 are the frozen v1 indexes.
FORMAT = 3
TIERS = ("official", "community")
KEYS = {"tier", "default", "verified", "yanked"}


def read_registry(root: Path) -> tuple[dict, set[str], list[str]]:
    """{name: entry} for the good entries of registry.toml, every name it
    lists, and the schema problems."""
    path = root / REGISTRY
    if not path.is_file():
        return {}, set(), [f"{REGISTRY}: missing"]
    try:
        data = tomllib.loads(path.read_text(encoding="utf-8"))
    except (ValueError, UnicodeDecodeError) as e:
        return {}, set(), [f"{REGISTRY}: {e}"]
    problems = [f"{REGISTRY}: unknown key {key}" for key in sorted(set(data) - {"plugins"})]
    plugins = data.get("plugins", {})
    if not isinstance(plugins, dict):
        return {}, set(), problems + [f"{REGISTRY}: plugins is not a table"]
    entries = {}
    for name, entry in plugins.items():
        where = f"{REGISTRY}: [plugins.{name}]"
        if not isinstance(entry, dict):
            problems.append(f"{where} is not a table")
            continue
        found = []
        tier = entry.get("tier")
        if tier is None:
            found.append(f"{where} needs a tier (official or community)")
        elif tier not in TIERS:
            found.append(f'{where} tier "{tier}" is not official or community')
        for key in ("default", "verified"):
            if key in entry and not isinstance(entry[key], bool):
                found.append(f"{where} {key} is not true or false")
        found += [f"{where} unknown key {key}" for key in sorted(set(entry) - KEYS)]
        if entry.get("default") is True and tier == "community":
            found.append(f"{where} a default must be official")
        if entry.get("verified") is True and tier == "official":
            found.append(f"{where} verified is for community plugins; official is above it")
        yanked = entry.get("yanked", {})
        if not isinstance(yanked, dict):
            found.append(f"{where} yanked is not a table of version = reason")
        else:
            for version, reason in yanked.items():
                if not core.VERSION.match(version):
                    found.append(f'{where} yanked "{version}" is not MAJOR.MINOR.PATCH')
                elif not isinstance(reason, str) or not reason.strip():
                    found.append(f'{where} yanked "{version}" needs a reason')
        problems += sorted(found)
        if not found:
            entries[name] = entry
    return entries, set(plugins), problems


def read_manifests(root: Path) -> tuple[dict, list[str]]:
    """{folder name: manifest} for each folder in plugins/, and problems."""
    manifests = {}
    problems = []
    for folder in sorted(p for p in (root / PLUGINS).iterdir() if p.is_dir()):
        where = f"{PLUGINS}/{folder.name}"
        path = folder / "plugin.toml"
        if not path.is_file():
            problems.append(f"{where}: no plugin.toml")
            continue
        try:
            manifest = tomllib.loads(path.read_text(encoding="utf-8"))
        except (ValueError, UnicodeDecodeError) as e:
            problems.append(f"{where}/plugin.toml: {e}")
            continue
        if manifest.get("name") != folder.name:
            problems.append(f"{where}/plugin.toml: name {manifest.get('name')!r} is not the folder's name")
            continue
        manifests[folder.name] = manifest
    return manifests, problems


def dependencies(manifest: dict) -> dict[str, str]:
    """{name: version range}: schema 1's ``requires`` (any version), or the
    required entries of ``[dependencies]``."""
    deps = {name: "*" for name in manifest.get("requires", []) if isinstance(name, str)}
    for name, spec in (manifest.get("dependencies") or {}).items():
        if isinstance(spec, dict):
            if spec.get("optional") is True:
                continue
            spec = spec.get("version", "*")
        deps[name] = spec if isinstance(spec, str) else "*"
    return deps


def problems(root: Path) -> list[str]:
    """Everything wrong with plugins/ and its registry.toml, sorted."""
    if not (root / PLUGINS).is_dir():
        return [f"{PLUGINS}/: missing"]
    entries, listed, found = read_registry(root)
    manifests, more = read_manifests(root)
    found += more
    folders = {p.name for p in (root / PLUGINS).iterdir() if p.is_dir()}
    if (root / REGISTRY).is_file():
        found += [f"{PLUGINS}/{name}: not in {REGISTRY}" for name in sorted(folders - listed) if name in manifests]
    found += [
        f"{REGISTRY}: [plugins.{name}] has no folder {PLUGINS}/{name}/" for name in sorted(listed - folders)
    ]
    for name, manifest in sorted(manifests.items()):
        if name not in entries:
            continue
        default = entries[name].get("default", False)
        own = manifest.get("default", False)
        if own != default:
            found.append(
                f"{PLUGINS}/{name}/plugin.toml: default = {str(own).lower()},"
                f" but {REGISTRY} says {str(default).lower()}"
            )
        if default:
            for dep in sorted(dependencies(manifest)):
                if not entries.get(dep, {}).get("default", False):
                    found.append(f"{PLUGINS}/{name}: a default, requires {dep}, which is not a default")
    return sorted(found)


def entry(folder: Path, manifest: dict, registry: dict) -> dict:
    files = core.read_dir(folder)
    if manifest.get("schema", 1) == 1:
        authors = [manifest["author"]] if isinstance(manifest.get("author"), str) else []
        h7 = {"min": manifest.get("min_h7")}
    else:
        authors = manifest.get("authors", [])
        h7 = dict(manifest.get("h7") or {})
    tier = registry["tier"]
    if tier == "community" and registry.get("verified"):
        tier = "verified"
    return {
        "version": manifest.get("version"),
        "description": manifest.get("description", ""),
        "authors": authors,
        "keywords": manifest.get("keywords", []),
        "license": manifest.get("license"),
        "repository": manifest.get("repository"),
        "h7": h7,
        "dependencies": dependencies(manifest),
        "tier": tier,
        "default": registry.get("default", False),
        "yanked": dict(registry.get("yanked", {})),
        "files": sorted(files),
        "hash": core.hash_files(files),
        "signature": None,
    }


def build(root: Path) -> dict:
    """The index; call :func:`problems` first."""
    entries, _, _ = read_registry(root)
    manifests, _ = read_manifests(root)
    plugins = {
        name: entry(root / PLUGINS / name, manifests[name], entries[name])
        for name in sorted(entries)
        if name in manifests
    }
    return {"format": FORMAT, "plugins": plugins, "signature": None}


def render(index: dict) -> str:
    return json.dumps(index, indent=2, sort_keys=True, ensure_ascii=False) + "\n"


USAGE = "usage: python devtools/registry/build_index.py check | build [--out PATH]"


def main(argv: list[str], root: Path = ROOT) -> int:
    if argv == ["check"]:
        command, out = "check", None
    elif argv == ["build"]:
        command, out = "build", root / PLUGINS / "index.json"
    elif len(argv) == 3 and argv[:2] == ["build", "--out"]:
        command, out = "build", Path(argv[2])
    else:
        print(USAGE, file=sys.stderr)
        return 2
    found = problems(root)
    if found:
        print("\n".join(found), file=sys.stderr)
        return 1
    index = build(root)
    if command == "build":
        out.parent.mkdir(parents=True, exist_ok=True)
        out.write_text(render(index), encoding="utf-8", newline="\n")
        print(f"{out}: {len(index['plugins'])} plugins")
    else:
        print(f"{REGISTRY} ok: {len(index['plugins'])} plugins")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
