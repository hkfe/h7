#!/usr/bin/env python3
"""Check the plugins in ``plugins/`` and the frozen v1 indexes.

    python scripts/registry.py build   # check; the v1 indexes are frozen
    python scripts/registry.py check [--verify-history]  # check
    python scripts/registry.py bump    # the defaults' versions to H7's, then check

Every plugin lives in ``plugins/``, H7's defaults too. Each ``plugins/<name>/`` holds ``init.luau``, any other files, and a
``plugin.toml``::

    name = "sparkle"
    version = "0.1.0"
    description = "Text that glints"
    author = "you"
    requires = ["motion"]
    min_h7 = "0.2.0"
    default = true       # optional: H7 ships it and seeds it

A plugin may use the newer manifest, ``schema = 2`` (the format is in
``docs/plugins/manifest.md``). Those are checked by the ``h7-manifest``
binary (``cargo build -p h7-manifest``; ``$H7_MANIFEST`` names it, else
it is looked for under ``target/``): there is one validator, in Rust.
Schema-2 plugins are left out of ``index.json`` (format 1), which older
installers read: they would not check what such a plugin needs. A
schema-2 plugin keeps a ``CHANGELOG.md`` with a section for its version.

A schema-3 plugin (the plugin API v2, ``src/init.luau``) is checked by
``h7 plugin check`` and the publish gates (``devtools/registry/gates.py``).
Here only its name, version and dependencies count: it keeps its own
version, not H7's, and the v1 indexes leave it out.

``index.v2.json`` includes both schemas, from release tags (v*) and the
working tree. Build and check need a full checkout. While the v1 indexes
are frozen (below) neither is rebuilt, so there is no history to verify and
``--verify-history`` only says so; with ``FROZEN`` empty, checking verifies
history and ``--verify-history`` also reports how many builds it checked.
The changelog rule is checked either way.

``check`` fails when the index is stale, a manifest is wrong, a name is
taken, dependencies do not resolve or form a cycle, a default needs a
plugin that is not a default, or a default's ``version`` is not H7's (the
workspace version in ``Cargo.toml``): the defaults ship with H7, so they
follow its version. ``bump`` sets the defaults' ``version`` and ``min_h7``
to H7's and rebuilds the index. h7-server embeds and seeds exactly the
``default = true`` plugins (its ``build.rs`` reads these manifests);
``cargo test -p h7-server --test registry`` checks that, and that every
Luau file loads.

**The v1 indexes are frozen.** 0.4 clients read ``plugin-registry/index.json``
and ``index.v2.json``; they stay at those paths, unchanged, until 0.6.0
(``FROZEN`` pins their SHA-256, and ``check`` fails when either differs).
The index H7 0.5 reads is ``plugins/index.json``, built by
``devtools/registry/build_index.py`` from the folders and
``plugins/registry.toml``. With ``FROZEN`` empty (the tests, on temporary
registries) ``build`` still writes both v1 indexes into ``plugins/`` and
``check`` compares them, as before the freeze.

Standard library only (Python 3.11+, for ``tomllib``).
"""

from __future__ import annotations

import hashlib
import io
import json
import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
REGISTRY = "plugins"
#: Where the frozen v1 indexes are, and their SHA-256 (of the LF text). They
#: were frozen as 0.4.1 left them on staging (with the backend plugin).
FROZEN_DIR = "plugin-registry"
FROZEN = {
    "index.json": "3f42f3888e5f88ac4c8badb6af367976e6a1152a83089d861a4244cdd4dd7d41",
    "index.v2.json": "82e3789818dbb6a24b0eb93c90c11bd5fd1e08c84a3bce76c032da8ba882971e",
}
sys.path.insert(0, str(ROOT / "tools"))

from h7pkg import core  # noqa: E402

KEYS = {"name", "version", "description", "author", "requires", "min_h7"}
# Keys a manifest may leave out.
OPTIONAL = {"schema", "permissions", "run", "default"}


def schema_1_permissions(text: str) -> set[str]:
    """What a schema-1 plugin may ask the user for: the keys of ``SERVICES``
    in server/h7-manifest/src/services.rs, less those declared with hosts,
    which need a schema-2 plugin.toml. Raises ValueError when the table is
    not where it was or has an entry this cannot read: the parse must not
    quietly drop a key. ``registry_problems`` checks the result against the
    h7-manifest binary's own list when that is built."""
    text = re.sub(r"//[^\n]*", "", text)
    table = re.search(r"pub const SERVICES: &\[Service\] = &\[(.*?)\n\];", text, re.DOTALL)
    if not table:
        raise ValueError("services.rs: no SERVICES table")
    body = table[1]
    keys: set[str] = set()
    entries = re.findall(r'\breason\("([^"]*)"\)', body)
    keys.update(entries)
    structs = re.findall(r'Service\s*\{\s*key:\s*"([^"]*)",\s*form:\s*Form::(\w+)', body)
    for key, form in structs:
        if form != "Hosts":
            keys.add(key)
    found = len(entries) + len(structs)
    listed = body.count("reason(") + len(re.findall(r"\bService\s*\{", body))
    bad = [k for k in [*entries, *(k for k, _ in structs)] if not re.fullmatch(r"[a-z][a-z0-9_]*", k)]
    if not found or found != listed or bad:
        raise ValueError(f"services.rs: cannot read the SERVICES table ({found} of {listed} entries; bad keys {bad})")
    return keys


def registry_problems(tool: Path | None) -> list[str]:
    """Problems when PERMISSIONS is not what the h7-manifest binary says (it
    reads the table itself). None without the binary."""
    if tool is None:
        return []
    shown = subprocess.run([str(tool), "services"], capture_output=True, text=True, encoding="utf-8")
    if shown.returncode != 0:
        return [f"h7-manifest services failed: {shown.stderr.strip() or shown.returncode}"]
    real = set(shown.stdout.split())
    if real != PERMISSIONS:
        return [
            "scripts/registry.py reads the schema-1 permissions as"
            f" {sorted(PERMISSIONS)}, but h7-manifest has {sorted(real)}: fix schema_1_permissions"
        ]
    return []


# What a plugin may ask the user for; H7 reads them from its .luau files'
# `--! permissions: model` lines, so the two must agree.
PERMISSIONS = schema_1_permissions((ROOT / "server/h7-manifest/src/services.rs").read_text(encoding="utf-8"))
EMBED = re.compile(r'include_(?:str|bytes)!\(\s*"([^"]*(?:\.luau|plugin\.toml))"')
PROGRAM = re.compile(r"^[A-Za-z0-9_][A-Za-z0-9_.-]{0,63}$")
# What separates the names on a `--!` line: commas and ASCII whitespace,
# as h7-manifest's `header_separator` (qa/fixtures/header-words.json).
HEADER_SEPARATOR = re.compile(r"[,\s]+", re.ASCII)


def header_words(text: str) -> list[str]:
    """The names in what follows ``--! permissions:`` or ``--! run:``."""
    return [p for p in HEADER_SEPARATOR.split(text) if p]


# What Rust's `str::trim_start` strips: Unicode White_Space.
WHITE_SPACE = "\t\n\x0b\x0c\r \x85\xa0\u1680" + "".join(map(chr, range(0x2000, 0x200B))) + "\u2028\u2029\u202f\u205f\u3000"


def headers(code: str) -> tuple[set[str], set[str]]:
    """The names on ``code``'s ``--! permissions:`` and ``--! run:`` lines,
    read as h7-manifest and h7-lua read them: lines end only at ``\\n``, so
    a lone carriage return stays inside a line (and separates names)."""
    perms: set[str] = set()
    runs: set[str] = set()
    for line in code.split("\n"):
        rest = line.lstrip(WHITE_SPACE)
        if not rest.startswith("--!"):
            continue
        rest = rest[3:].lstrip(WHITE_SPACE)
        for prefix, into in (("permissions:", perms), ("run:", runs)):
            if rest.startswith(prefix):
                into.update(header_words(rest[len(prefix) :]))
    return perms, runs


def folder_headers(folder: Path) -> tuple[set[str], set[str]]:
    """:func:`headers` over every ``.luau`` file of a plugin folder, as
    h7-manifest reads a schema-1 folder and H7 adds each required module's
    names. Clutter is left out: it is not published. Bytes are decoded
    without newline translation, so a lone carriage return stays one."""
    perms: set[str] = set()
    runs: set[str] = set()
    for path in sorted(folder.rglob("*.luau")):
        if not path.is_file() or core.clutter(path.relative_to(folder).as_posix()):
            continue
        try:
            code = path.read_bytes().decode("utf-8")
        except (OSError, UnicodeDecodeError):
            continue
        p, r = headers(code)
        perms |= p
        runs |= r
    return perms, runs


def manifest_tool(root: Path) -> Path | None:
    """The ``h7-manifest`` binary: ``$H7_MANIFEST``, else the newest build
    under ``$CARGO_TARGET_DIR`` or ``target/``."""
    named = os.environ.get("H7_MANIFEST")
    if named:
        return Path(named) if Path(named).is_file() else None
    exe = "h7-manifest.exe" if os.name == "nt" else "h7-manifest"
    targets = [Path(t) for t in [os.environ.get("CARGO_TARGET_DIR")] if t] + [root / "target"]
    found = [t / kind / exe for t in targets for kind in ("debug", "release") if (t / kind / exe).is_file()]
    return max(found, key=lambda p: p.stat().st_mtime) if found else None


def v1_entry(manifest: dict) -> dict:
    """The same fields as h7-manifest index-entry, for the old schema."""
    permissions: dict = {key: True for key in manifest.get("permissions", [])}
    if "run" in permissions:
        permissions["run"] = {"programs": manifest["run"]}
    return {
        "name": manifest["name"],
        "version": manifest["version"],
        "description": manifest["description"],
        "authors": [manifest["author"]],
        "keywords": [],
        "repository": None,
        "license": None,
        "default": manifest.get("default", False),
        "h7": {"api": "^1", "min": manifest["min_h7"]},
        "dependencies": {dep: "*" for dep in manifest["requires"]},
        "optional": {},
        "conflicts": {},
        "permissions": permissions,
        "lazy": None,
        "settings": 0,
        "errors": 0,
    }


def v2_entry(folder: Path, tool: Path | None, where: str) -> dict:
    if tool is None:
        raise core.Failure(f"{where}: schema 2 needs the h7-manifest binary (set H7_MANIFEST)")
    shown = subprocess.run([str(tool), "index-entry", str(folder)], capture_output=True, text=True, encoding="utf-8")
    if shown.returncode != 0:
        raise core.Failure(f"{where}: h7-manifest index-entry failed: {shown.stderr.strip()}")
    return json.loads(shown.stdout)


def check_v2(folder: Path, tool: Path | None, where: str) -> tuple[dict | None, list[str]]:
    """Validate the live plugin, including its folder name and lazy calls."""
    if tool is None:
        return None, [f"{where}: schema 2 needs the h7-manifest binary: cargo build -p h7-manifest (or set H7_MANIFEST)"]
    problems = []
    check = subprocess.run([str(tool), "check", str(folder)], capture_output=True, text=True, encoding="utf-8")
    for line in check.stdout.splitlines():
        # `<dir>: [file:line:col: ]<level> <code>: <message>`
        rest = line.split(": ", 1)[1] if ": " in line else line
        if re.search(r"(^|: )error h7/", rest):
            problems.append(f"{where}: {rest}")
    if check.returncode not in (0, 1) or (check.returncode == 1 and not problems):
        problems.append(f"{where}: h7-manifest check failed: {(check.stderr or check.stdout).strip()}")
    if problems:
        return None, problems
    return v2_entry(folder, tool, where), problems


def is_v3(manifest: dict) -> bool:
    """A plugin API v2 manifest (schema 3): ``h7 plugin check`` and the
    publish gates (devtools/registry/gates.py) check it, and the frozen
    v1 indexes never list it."""
    schema = manifest.get("schema")
    return type(schema) is int and schema >= 3


def v3_problems(folder: Path, manifest: dict, where: str) -> tuple[list[str], dict]:
    """What this file checks of a schema-3 plugin: its name and version,
    and its required dependencies for the graph. It keeps its own version
    (the publish gates' semver rule), not H7's."""
    problems = []
    if manifest.get("name") != folder.name:
        problems.append(f"{where}/plugin.toml: name {manifest.get('name')!r} is not the folder's name")
    if not core.VERSION.match(str(manifest.get("version", ""))):
        problems.append(f"{where}/plugin.toml: version is not MAJOR.MINOR.PATCH")
    deps = manifest.get("dependencies") or {}
    required = sorted(
        name for name, spec in (deps.items() if isinstance(deps, dict) else [])
        if not (isinstance(spec, dict) and spec.get("optional") is True)
    )
    default = manifest.get("default") is True
    return problems, {"version": str(manifest.get("version", "")), "requires": required, "default": default}


def load(root: Path) -> tuple[dict, dict, list[str]]:
    """Format 1, all current manifests and files for format 2, and problems."""
    try:
        import tomllib
    except ImportError:
        sys.exit("scripts/registry.py needs Python 3.11 or later (tomllib)")
    registry = root / REGISTRY
    problems: list[str] = []
    plugins: dict[str, dict] = {}
    current = {}
    # Schema-2 plugins: checked, and in the dependency graph, but not in
    # index.json (format 1).
    newer: dict[str, dict] = {}
    seen: dict[str, str] = {}
    tool = None
    for folder in sorted(p for p in registry.iterdir() if p.is_dir()):
        where = f"{REGISTRY}/{folder.name}"
        manifest_path = folder / "plugin.toml"
        if not manifest_path.is_file():
            problems.append(f"{where}: no plugin.toml")
            continue
        try:
            manifest = tomllib.loads(manifest_path.read_text(encoding="utf-8"))
        except (ValueError, UnicodeDecodeError) as e:
            problems.append(f"{where}/plugin.toml: {e}")
            continue
        entry_file = "src/init.luau" if is_v3(manifest) else "init.luau"
        if not (folder / entry_file).is_file():
            problems.append(f"{where}: no {entry_file}")
        if manifest.get("schema") is not None and manifest.get("schema") != 1:
            if folder.name.lower() in seen:
                problems.append(f"{where}: the name is taken by {REGISTRY}/{seen[folder.name.lower()]}")
            seen[folder.name.lower()] = folder.name
            if is_v3(manifest):
                found, entry = v3_problems(folder, manifest, where)
                problems += found + file_problems(folder, where, entry["default"])
                newer[folder.name] = entry
                continue
            tool = tool or manifest_tool(root)
            canonical, found = check_v2(folder, tool, where)
            problems += found
            if canonical is not None:
                problems += file_problems(folder, where, bool(canonical.get("default")))
                version = h7_version(root)
                if canonical.get("default") and canonical["version"] != version:
                    problems.append(
                        f"{where}/plugin.toml: a default, version {canonical['version']} is not"
                        f" H7's {version} (Cargo.toml): run python scripts/registry.py bump"
                    )
                newer[folder.name] = {
                    "version": canonical["version"],
                    "requires": sorted(canonical["dependencies"]),
                    "default": bool(canonical.get("default")),
                }
                files = core.read_dir(folder)
                problems += changelog_problems(canonical, files, manifest.get("changelog"), where)
                current[folder.name] = (canonical, files, manifest.get("changelog"))
            continue
        for key in sorted(KEYS - set(manifest)):
            problems.append(f"{where}/plugin.toml: missing {key}")
        schema = manifest.get("schema", 1)
        if type(schema) is not int or schema != 1:
            problems.append(f"{where}/plugin.toml: schema must be 1 or 2, found {schema!r}")
        for key in sorted(set(manifest) - KEYS - OPTIONAL):
            problems.append(f"{where}/plugin.toml: unknown key {key}")
        name = manifest.get("name")
        if name != folder.name:
            problems.append(f"{where}/plugin.toml: name {name!r} is not the folder's name")
        if not core.NAME.match(folder.name):
            problems.append(f"{where}: a name is lowercase letters, digits and -, up to 40")
        if core.device_name(folder.name):
            problems.append(f"{where}: the name is a Windows device name")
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
        problems += file_problems(folder, where, default)
        files = core.read_dir(folder)
        current[folder.name] = (manifest, files, None)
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
    problems += dependency_problems({**plugins, **newer})
    for name, entry in sorted(plugins.items()):
        for dep in entry["requires"]:
            # h7-server gives a bridged one to h7.require while its v2
            # plugin runs, and 0.4's installer reads the frozen index.
            if dep in newer and dep not in core.BRIDGED:
                problems.append(
                    f"{REGISTRY}/{name}: requires {dep}, which uses schema 2: older installers cannot see it;"
                    f" move {name} to schema 2 too"
                )
    return {"format": core.INDEX_FORMAT, "plugins": plugins}, current, problems


def changelog_problems(entry: dict, files: dict[str, bytes], changelog: str | None, where: str) -> list[str]:
    """A schema-2 plugin keeps a section for its version, unless it is a
    default (H7's changelog covers those). Schema-1 plugins predate the rule."""
    log = core.changelog_path(changelog)
    if entry.get("default") or core.release_notes(files.get(log, b""), entry["version"]) is not None:
        return []
    return [f"{where}/{log}: no section for version {entry['version']} (## {entry['version']})"]


def file_problems(folder: Path, where: str, default: bool) -> list[str]:
    """Allow the scaffold's local files, except in a default plugin: the
    server embeds and hashes every file of those (build.rs, seed.rs), so
    one would look edited. core.read_dir leaves them out of the index and
    hash along with all other clutter."""
    problems = []
    for path in sorted(folder.rglob("*")):
        rel = path.relative_to(folder).as_posix()
        local = rel in (".luaurc", ".gitignore") or rel.startswith((".h7-types/", ".vscode/"))
        if local and not default:
            continue
        if core.clutter(rel) and path.is_file():
            problems.append(f"{where}/{rel}: hidden, generated or backup files do not belong here")
    return problems


def permission_problems(folder: Path, wanted: object, where: str) -> list[str]:
    if not isinstance(wanted, list) or not all(isinstance(p, str) for p in wanted):
        return [f"{where}/plugin.toml: permissions is not a list of names"]
    problems = [f"{where}/plugin.toml: unknown permission {p}" for p in wanted if p not in PERMISSIONS]
    header = folder_headers(folder)[0]
    if header != set(wanted):
        problems.append(
            f"{where}: plugin.toml's permissions {sorted(wanted)} do not match"
            f" the .luau files' --! permissions lines {sorted(header)}"
        )
    return problems


def run_problems(folder: Path, manifest: dict, where: str) -> list[str]:
    """``run = ["gh", "git"]``: bare program names, given exactly when the
    ``run`` permission is, matching the ``--! run:`` lines of its ``.luau`` files."""
    wanted = manifest.get("run", [])
    asks = "run" in (manifest.get("permissions") or [])
    if not isinstance(wanted, list) or not all(isinstance(p, str) for p in wanted):
        return [f"{where}/plugin.toml: run is not a list of program names"]
    problems = [f"{where}/plugin.toml: run: {p!r} is not a bare program name" for p in wanted if not PROGRAM.match(p)]
    if asks and not wanted:
        problems.append(f"{where}/plugin.toml: the run permission needs run = [the programs]")
    if wanted and not asks:
        problems.append(f"{where}/plugin.toml: run needs the run permission")
    header = folder_headers(folder)[1]
    if header != set(wanted):
        problems.append(
            f"{where}: plugin.toml's run {sorted(wanted)} does not match the .luau files' --! run lines {sorted(header)}"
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
    """h7-server embeds and seeds the defaults: its build script reads
    ``default = true`` from ``plugins/registry.toml``, and
    nothing else may list or embed default plugins by hand."""
    problems = []
    server = root / "server/h7-server"
    build = server / "build.rs"
    if not build.is_file() or '"registry.toml"' not in build.read_text(encoding="utf-8"):
        problems.append(f"server/h7-server/build.rs: does not embed the defaults {REGISTRY}/registry.toml marks")
    seed = server / "src/seed.rs"
    if 'include!(concat!(env!("OUT_DIR"), "/defaults.rs"))' not in seed.read_text(encoding="utf-8"):
        problems.append("server/h7-server/src/seed.rs: does not seed the defaults build.rs embeds")
    # builtin.luau is H7's own commands, not a plugin; bridges/ holds v1
    # modules h7.require gives while the v2 plugin runs (plugins.rs); apis/
    # holds the API contracts (a test reads Theme.d.luau's tokens).
    apis = (root / "apis").resolve()
    for rs in sorted((server / "src").rglob("*.rs")):
        for path in EMBED.findall(rs.read_text(encoding="utf-8")):
            if (rs.parent / path).resolve().is_relative_to(apis):
                continue
            if path != "builtin.luau" and not path.startswith("bridges/"):
                rel = rs.relative_to(root).as_posix()
                problems.append(f"{rel}: embeds {path} by hand; mark the plugin default = true in {REGISTRY}/registry.toml instead")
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


def plugin_api(root: Path) -> str:
    """The API version the server exposes as h7.api.version."""
    source = "server/h7-lua/src/api_version.rs"
    text = (root / source).read_text(encoding="utf-8")
    match = re.search(r'^pub const API_VERSION: &str = "([^"]+)";', text, re.MULTILINE)
    if not match:
        raise core.Failure(f"{source}: cannot find API_VERSION")
    return match[1]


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
# Schema 2: the top-level version only (tables may have a version key too).
TOP_VERSION_LINE = re.compile(r'^(version\s*=\s*)"[^"]*"', re.MULTILINE)


def bump(root: Path) -> list[str]:
    """Sets every default's ``version`` and ``min_h7`` to H7's; what changed."""
    version = h7_version(root)
    if version is None:
        sys.exit("Cargo.toml: no [workspace.package] version")
    import tomllib

    changed = []
    for folder in sorted(p for p in (root / REGISTRY).iterdir() if p.is_dir()):
        path = folder / "plugin.toml"
        try:
            text = path.read_text(encoding="utf-8")
            manifest = tomllib.loads(text)
        except (OSError, ValueError, UnicodeDecodeError):
            continue
        if manifest.get("default") is not True or is_v3(manifest):
            continue
        name = folder.name
        entry = {"version": manifest.get("version")}
        if manifest.get("schema", 1) == 1:
            new = VERSION_LINE.sub(lambda m: f'{m.group(1)}"{version}"', text)
        else:
            new = TOP_VERSION_LINE.sub(lambda m: f'{m.group(1)}"{version}"', text, count=1)
        if new != text:
            path.write_text(new, encoding="utf-8", newline="\n")
            changed.append(f"{name} {entry['version']} -> {version}")
    return changed


def render(index: dict) -> str:
    return json.dumps(index, indent=2, sort_keys=True) + "\n"


def git(root: Path, *args: str, data: bytes | None = None) -> bytes:
    result = subprocess.run(["git", *args], cwd=root, input=data, capture_output=True)
    if result.returncode:
        raise core.Failure(f"git {args[0]} failed: {result.stderr.decode('utf-8', 'replace').strip()}")
    return result.stdout


def is_shallow(root: Path) -> bool:
    return git(root, "rev-parse", "--is-shallow-repository").strip() == b"true"


def tagged_files(root: Path, commit: str) -> dict[str, dict[str, bytes]]:
    """Read the actual files at a release, independent of its checked-in index.
    Batch the blobs so each release takes two git calls regardless of size."""
    tree = git(root, "ls-tree", "-rz", commit, "--", REGISTRY + "/")
    paths = []
    for record in tree.split(b"\0"):
        if not record:
            continue
        info, path = record.split(b"\t", 1)
        parts = path.decode("utf-8").split("/", 2)
        if len(parts) == 3 and not core.clutter(parts[2]):
            paths.append((parts[1], parts[2], info.split()[2]))
    request = b"".join(oid + b"\n" for _, _, oid in paths)
    blobs = io.BytesIO(git(root, "cat-file", "--batch", data=request))
    folders: dict[str, dict[str, bytes]] = {}
    for name, rel, oid in paths:
        header = blobs.readline().split()
        if len(header) != 3 or header[:2] != [oid, b"blob"]:
            raise core.Failure(f"{commit}:{REGISTRY}/{name}/{rel}: cannot read blob")
        folders.setdefault(name, {})[rel] = blobs.read(int(header[2]))
        if blobs.read(1) != b"\n":
            raise core.Failure(f"{commit}:{REGISTRY}/{name}/{rel}: incomplete blob")
    return folders


PLUGIN_FIELDS = ("description", "authors", "keywords", "repository", "license", "default")
VERSION_FIELDS = ("h7", "dependencies", "optional", "conflicts", "permissions", "lazy", "settings", "errors")


def add_build(plugins: dict, entry: dict, files: dict[str, bytes], changelog: str | None, commit: str | None) -> None:
    """Fold one snapshot into the index, oldest release first, working tree last."""
    if entry.get("schema", 1) == 1:
        entry = v1_entry(entry)
    name, version = entry["name"], entry["version"]
    plugin = plugins.setdefault(name, {"versions": {}})
    versions = plugin["versions"]
    builds = versions.get(version, {}).get("builds", [])
    digest = core.hash_files(files)
    for build in builds:
        if build["hash"] == digest:
            if commit is not None:
                return
            # HEAD always wins, even when it reverts to a previously released hash.
            builds.remove(build)
            break
    builds.append({"commit": commit, "hash": digest, "files": sorted(files)})

    notes = core.release_notes(files.get(core.changelog_path(changelog), b""), version)
    if notes is None and entry["default"]:
        notes = "See H7's changelog."
    # load() already failed a schema-2 plugin with no section (changelog_problems).
    plugin.update({key: entry[key] for key in PLUGIN_FIELDS})
    plugin["latest"] = version
    versions[version] = {
        **{key: entry[key] for key in VERSION_FIELDS},
        "builds": builds,
        "files": sorted(files),
        "notes": notes or "",
        "yanked": None,
    }


def apply_yanks(path: Path, plugins: dict) -> None:
    """The v1 indexes' yanks (``yanked.toml``); 0.5's are in ``plugins/registry.toml``."""
    import tomllib

    if not path.exists():
        return
    try:
        yanked = tomllib.loads(path.read_text(encoding="utf-8"))
    except ValueError as e:
        raise core.Failure(f"{REGISTRY}/yanked.toml: {e}") from e
    for name, versions in yanked.items():
        if not isinstance(versions, dict):
            raise core.Failure(f"{REGISTRY}/yanked.toml: expected a table for {name}")
        for version, reason in versions.items():
            if not isinstance(reason, str) or not reason.strip():
                raise core.Failure(f"{REGISTRY}/yanked.toml: {name} {version} needs a reason")
            if name not in plugins or version not in plugins[name]["versions"]:
                raise core.Failure(f"{REGISTRY}/yanked.toml: unknown version {name} {version}")
            plugins[name]["versions"][version]["yanked"] = reason


def index_v2(root: Path, current: dict) -> dict:
    import tomllib

    plugins = {}
    tags = git(root, "tag", "--list", "v*", "--sort=version:refname").decode("utf-8").splitlines()
    if not tags:
        # A clone without its tags would drop every released build.
        try:
            old = json.loads((root / REGISTRY / "index.v2.json").read_text(encoding="utf-8"))
        except (OSError, ValueError):
            old = {}
        released = any(
            build.get("commit")
            for plugin in old.get("plugins", {}).values()
            for version in plugin.get("versions", {}).values()
            for build in version.get("builds", [])
        )
        if released:
            raise core.Failure("no v* release tags in this clone, but the index lists released builds: git fetch --tags")
    for tag in tags:
        commit = git(root, "rev-parse", "--verify", f"refs/tags/{tag}^{{commit}}").decode().strip()
        for name, files in tagged_files(root, commit).items():
            if "plugin.toml" not in files:
                continue
            where = f"{tag}:{REGISTRY}/{name}"
            try:
                manifest = tomllib.loads(files["plugin.toml"].decode("utf-8"))
                entry = manifest
                if manifest.get("schema", 1) != 1:
                    # index-entry only needs the manifest for schema 2.
                    with tempfile.TemporaryDirectory() as tmp:
                        (Path(tmp) / "plugin.toml").write_bytes(files["plugin.toml"])
                        entry = v2_entry(Path(tmp), manifest_tool(root), where)
                add_build(plugins, entry, files, manifest.get("changelog"), commit)
            except (KeyError, ValueError) as e:
                raise core.Failure(f"{where}: {e}") from e
    for entry, files, changelog in current.values():
        add_build(plugins, entry, files, changelog, None)
    apply_yanks(root / REGISTRY / "yanked.toml", plugins)
    index = {"format": 2, "api": plugin_api(root), "plugins": plugins}
    # The Git blob SHA of the canonical data stays valid when the index
    # itself is committed, and across commits unrelated to the registry.
    index["generated_from"] = git(root, "hash-object", "--stdin", data=render(index).encode()).decode().strip()
    return index


def main(argv: list[str], root: Path = ROOT) -> int:
    if argv not in (["build"], ["check"], ["check", "--verify-history"], ["bump"]):
        print("usage: python scripts/registry.py build|check [--verify-history]|bump", file=sys.stderr)
        return 2
    try:
        if is_shallow(root):
            raise core.Failure("registry history requires a full checkout: shallow repository (git fetch --unshallow --tags)")
        return run(argv[0], root, report_history="--verify-history" in argv)
    except (core.Failure, OSError, ValueError) as e:
        print(e, file=sys.stderr)
        return 1


def frozen_problems(root: Path) -> list[str]:
    """The frozen v1 indexes are where they were, unchanged."""
    problems = []
    for filename, digest in sorted(FROZEN.items()):
        path = root / FROZEN_DIR / filename
        try:
            data = path.read_bytes().replace(b"\r\n", b"\n")
        except OSError:
            problems.append(f"{FROZEN_DIR}/{filename}: missing; the v1 index stays for 0.4 clients until 0.6.0")
            continue
        if hashlib.sha256(data).hexdigest() != digest:
            problems.append(f"{FROZEN_DIR}/{filename}: changed; the v1 index is frozen until 0.6.0")
    return problems


def run(command: str, root: Path, *, report_history: bool) -> int:
    if command == "bump":
        for line in bump(root):
            print(f"bumped {line}")
    index, current, problems = load(root)
    problems += embedding_problems(root)
    problems += version_problems(root, index)
    problems += registry_problems(manifest_tool(root))
    if FROZEN:
        problems += frozen_problems(root)
    if problems:
        raise core.Failure("\n".join(problems))
    if FROZEN:
        if report_history:
            print("no history to verify: the v1 indexes are frozen until 0.6.0")
        print(f"registry ok: {len(current)} plugins; the v1 indexes are frozen")
        return 0
    full = index_v2(root, current)
    indexes = {"index.json": index, "index.v2.json": full}
    for filename, contents in indexes.items():
        path = root / REGISTRY / filename
        expected = render(contents)
        same = path.is_file() and path.read_bytes().replace(b"\r\n", b"\n") == expected.encode("utf-8")
        if command == "check":
            if not same:
                problems.append(f"{REGISTRY}/{filename} is out of date: run python scripts/registry.py build")
        else:
            if not same:
                path.write_text(expected, encoding="utf-8", newline="\n")
            print(f"{REGISTRY}/{filename}: {len(contents['plugins'])} plugins")
    if problems:
        raise core.Failure("\n".join(problems))
    if report_history:
        versions = [v for plugin in full["plugins"].values() for v in plugin["versions"].values()]
        builds = sum(len(v["builds"]) for v in versions)
        print(f"verified {builds} builds across {len(versions)} plugin versions")
    if command == "check":
        print(f"registry ok: {len(current)} plugins")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
