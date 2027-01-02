#!/usr/bin/env python3
"""Check ``plugins/registry.toml`` and build ``plugins/marketplace.json`` from it.

    python devtools/registry/build_index.py check
    python devtools/registry/build_index.py build [--out PATH] [--previous PATH] [--compat PATH] [--published DIR]

Every plugin lives in ``plugins/<name>/``; its ``plugin.toml`` is the
author's. ``plugins/registry.toml`` holds what the author does not set, one
table per plugin::

    [plugins.git]
    tier = "official"        # or "community" (required)
    default = true           # H7 ships and seeds it; official only
    verified = false         # a maintainer checked the publisher; community only
    h7 = "<0.6.0"            # the H7 versions every build runs on, when not all
    incompatible = "0.6.0"   # the first H7 it does not start on; not on a default
    reason = "the reason"    # why, shown when someone names it; needs incompatible
    [plugins.git.yanked]
    "0.3.0" = "the reason"

    [plugins.old]
    removed = "the reason"   # its folder is gone; the index keeps its history

``check`` fails when the file does not follow that schema, when a folder
has no entry or an entry no folder, when a folder's ``plugin.toml`` is
missing or named for another folder, when a manifest's own ``default``
disagrees with the registry's (manifests still carry it), when a default
requires a plugin that is not a default, when a default's own version is
yanked, or when an ``h7`` range allows the version ``incompatible`` names.

``build`` checks, then writes the index (``plugins/marketplace.json`` unless
``--out`` names another path). Each plugin has its tier (``verified`` for
a verified community plugin), ``trust`` (the ``Trust`` of the plugins
schema: ``official``, or ``community`` for a verified or other community
plugin), default, yanked versions, ``h7`` when registry.toml sets one,
``incompatible`` and ``reason`` when it sets them, ``latest`` (the
folder's version) and ``versions``: one entry per version with every key
its author's ``plugin.toml`` sets (schema 1's keys in their schema-2
form), ``starts_on`` (the H7 versions the build starts on: its
manifest's ``[h7] min``, the registry's ``h7`` and below
``incompatible``), the release notes from its changelog, its files and
content hash (the hash ``h7-server`` seeds with). The signature fields stay null until
publishing signs them (M9.3), and the provenance fields (``attestation``,
the id of the build's GitHub build attestation, and ``commit``, the commit
it was packed from) until publishing records them (design spec 17.8). The
index is generated, never edited by hand.

``build --previous PATH`` keeps the versions of the last published index
that the folders no longer hold, so older builds stay listed and a yank
can name one. It fails when a folder's version is below the published
latest, or equals a published version with other files, when a yank names
a version the index does not list, or when a published plugin is gone
without a ``removed`` entry. A removed plugin stays in the index as
``{removed, latest, versions}``, so a later build still checks a plugin
that comes back under its name against what was published.

``build --compat PATH`` reads ``compat.json``, the weekly compat matrix
(``devtools/registry/compat.py``), and gives each version it lists
``works_with``: the H7 versions its specs passed on, oldest first. A
version the matrix has not checked has no ``works_with``.

Each version also lists ``codes``: one ``CodeInfo`` (error codes spec 9.1)
per ``[errors.<code>]`` of its manifest, so the registry site lists them on
the plugin's page and ``h7 explain`` can answer for a plugin that is not
installed. An API 2 entry (``level``, ``message``, ``help``) reads as
``h7-server plugin migrate`` writes it (spec 8.1).

Each version ``build`` makes from a folder gets ``quality``: ``bronze``,
``silver``, ``gold`` or null, from checks only
(``devtools/registry/quality.py``). The compat check reads the
``--compat`` matrix, so without it no version is gold. A version kept from
``--previous`` keeps the ``quality`` it was published with. It is not
``tier``: a build's ``tier`` is who signed it (official, verified or
community).

Each plugin also gets ``trust_card``, next to ``trust``: the trust card
of its latest version (plugin API v3 spec 17.3), the same card the host
builds (``plugins.TrustCard``, ``server/plugins/host/src/trust_card.rs``),
for the site. What it can do is each held scope's ``doc`` from
``grants.json``; network and programs are what the grant holds, with each
ACP preset's program; hooks, tools and jobs carry the manifest's words.
Its quality and ``works_with`` come from the version entry. The scan and
provenance (``commit`` and ``attestation``) are what publishing recorded,
so they come from the signed index: ``build --published DIR`` reads the
one published in ``DIR`` (``marketplace.json``, or ``index.json`` from an
older branch, and its ``builds/``). They are copied only when the
published build of the latest version holds the folder's files, the same
content hash; without ``--published`` they stay empty. They go on the card
only, never into the version entry. Every badge comes from a check;
``since``, ``adds`` and ``drops`` are for an update, so they stay empty
here.

Standard library only (Python 3.11+, for ``tomllib``).
"""

from __future__ import annotations

import gzip
import io
import json
import re
import sys
import tarfile
import tomllib
from functools import cache
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "packaging"))

from h7pkg import core, semver  # noqa: E402

sys.path.insert(0, str(Path(__file__).resolve().parent))

import compat as compat_matrix  # noqa: E402
import quality  # noqa: E402

PLUGINS = "plugins"
REGISTRY = f"{PLUGINS}/registry.toml"
#: The schema, for the scope each hook point needs (``[hooks.<key>] scope``).
SCHEMA = "server/services/schema"
#: The scope a ``[schedule.<name>]`` table grants (plugin API v3 23.5).
JOBS_SCOPE = "schedule:jobs"
#: The scope a ``[context.<source>]`` table grants (plugin API v3 23.3).
CONTEXT_SCOPE = "context:provide"
#: The folder of a plugin's ACP presets, which run outside the sandbox.
PRESETS = "backends"
#: The index's format: 1 and 2 were 0.4's v1 indexes.
FORMAT = 3
TIERS = ("official", "community")
KEYS = {"tier", "default", "verified", "yanked", "removed", "h7", "incompatible", "reason"}
#: Names h7.adam.lol/plugins uses for its own pages (devtools/docs/h7docs/library.py).
RESERVED = {"index", "category"}
#: Manifest keys the index does not copy: the name is the index's key and
#: registry.toml owns default. Schema 1's other keys become schema 2's.
NOT_COPIED = {"name", "default"}
SCHEMA_1 = {"author", "requires", "min_h7", "run"}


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
        if name in RESERVED:
            found.append(f"{where} the name {name} is reserved for the plugin library's own pages")
        if "removed" in entry:
            removed = entry["removed"]
            if not isinstance(removed, str) or not removed.strip():
                found.append(f"{where} removed needs a reason")
            found += [f"{where} a removed plugin has only a reason; unknown key {key}"
                      for key in sorted(set(entry) - {"removed"})]
            problems += sorted(found)
            continue
        tier = entry.get("tier")
        if tier is None:
            found.append(f"{where} needs a tier (official or community)")
        elif tier not in TIERS:
            found.append(f'{where} tier "{tier}" is not official or community')
        for key in ("default", "verified"):
            if key in entry and not isinstance(entry[key], bool):
                found.append(f"{where} {key} is not true or false")
        found += [f"{where} unknown key {key}" for key in sorted(set(entry) - KEYS)]
        if "h7" in entry:
            found += h7_problems(where, entry["h7"], entry.get("default") is True)
        found += incompatible_problems(where, entry)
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


def h7_problems(where: str, h7, default: bool) -> list[str]:
    """What is wrong with an entry's ``h7``: an H7 version range, and not
    on a default, which ships with every H7."""
    if not isinstance(h7, str) or not h7.strip():
        return [f"{where} h7 is not an H7 version range"]
    try:
        semver.Req.parse(h7)
    except semver.SemverError as e:
        return [f'{where} h7 "{h7}" is not an H7 version range: {e}']
    return [f"{where} a default ships with every H7, so it has no h7 range"] if default else []


def incompatible_problems(where: str, entry: dict) -> list[str]:
    """What is wrong with an entry's ``incompatible`` and ``reason``: the
    first H7 version it does not start on, with a reason; not on a
    default, and not inside the entry's own ``h7`` range."""
    if "incompatible" not in entry:
        return [f"{where} reason is only for an incompatible plugin"] if "reason" in entry else []
    version = entry["incompatible"]
    found = []
    if not isinstance(version, str) or not core.VERSION.match(version):
        found.append(f"{where} incompatible is not an H7 version (MAJOR.MINOR.PATCH)")
    reason = entry.get("reason")
    if not isinstance(reason, str) or not reason.strip():
        found.append(f"{where} incompatible needs a reason")
    if entry.get("default") is True:
        found.append(f"{where} a default starts on every H7 it ships with, so it is not incompatible")
    if not found and isinstance(entry.get("h7"), str):
        try:
            allows = semver.Req.parse(entry["h7"]).matches(semver.Version.parse(version))
        except semver.SemverError:
            allows = False  # h7_problems reports it
        if allows:
            found.append(f'{where} h7 "{entry["h7"]}" allows {version}, which incompatible says it does not start on')
    return found


def starts_on(manifest: dict, registry: dict) -> str:
    """The H7 versions a plugin's build starts on: from its ``[h7] min``,
    the registry's ``h7`` and below its ``incompatible``, as one range."""
    parts = []
    h7 = manifest.get("h7")
    minimum = h7.get("min") if isinstance(h7, dict) else manifest.get("min_h7")
    if isinstance(minimum, str):
        parts.append(f">={minimum}")
    if isinstance(registry.get("h7"), str):
        parts.append(registry["h7"])
    if isinstance(registry.get("incompatible"), str):
        parts.append(f"<{registry['incompatible']}")
    comparators = []
    for part in parts:
        try:
            req = semver.Req.parse(part)
        except semver.SemverError:
            continue
        for comparator in req.comparators:
            if str(comparator) not in comparators:
                comparators.append(str(comparator))
    return ", ".join(comparators) or "*"


def trust(registry: dict) -> str:
    """The plugins schema's ``Trust`` of a registry build: official, or
    community (a verified community plugin is still community)."""
    return "official" if registry["tier"] == "official" else "community"


def removed(root: Path) -> dict[str, str]:
    """{name: reason} for the plugins registry.toml marks removed."""
    try:
        data = tomllib.loads((root / REGISTRY).read_text(encoding="utf-8"))
    except (OSError, ValueError, UnicodeDecodeError):
        return {}
    plugins = data.get("plugins")
    if not isinstance(plugins, dict):
        return {}
    return {
        name: entry["removed"]
        for name, entry in plugins.items()
        if isinstance(entry, dict) and "removed" in entry
    }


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
    gone = set(removed(root))
    found += [
        f"{REGISTRY}: [plugins.{name}] has no folder {PLUGINS}/{name}/"
        for name in sorted(listed - folders - gone)
    ]
    found += [
        f"{REGISTRY}: [plugins.{name}] is removed, but {PLUGINS}/{name}/ is still there"
        for name in sorted(gone & folders)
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
        if default and manifest.get("version") in entries[name].get("yanked", {}):
            found.append(f"{PLUGINS}/{name}: a default, its version {manifest.get('version')} is yanked")
        if default:
            for dep in sorted(dependencies(manifest)):
                if not entries.get(dep, {}).get("default", False):
                    found.append(f"{PLUGINS}/{name}: a default, requires {dep}, which is not a default")
    return sorted(found)


def permissions(manifest: dict) -> dict:
    """Schema 2's ``[permissions]`` table; schema 1's list becomes
    ``{name: true}`` with ``run`` as ``{"programs": [...]}``."""
    found = manifest.get("permissions")
    if isinstance(found, dict):
        return dict(found)
    table: dict = {name: True for name in found or [] if isinstance(name, str)}
    if "run" in table:
        table["run"] = {"programs": list(manifest.get("run", []))}
    return table


def optional(manifest: dict) -> dict[str, str]:
    """{name: version range} of the optional entries of ``[dependencies]``."""
    found = {}
    for name, spec in (manifest.get("dependencies") or {}).items():
        if isinstance(spec, dict) and spec.get("optional") is True:
            version = spec.get("version", "*")
            found[name] = version if isinstance(version, str) else "*"
    return found


def first_sentence(text: str) -> str:
    """The text up to its first full stop, without it."""
    end = text.find(". ")
    return (text if end < 0 else text[:end]).rstrip(".")


def holes(*texts: str) -> list[str]:
    """The ``{name}`` holes of ``texts``, each once, in order."""
    found = []
    for text in texts:
        for hole in re.findall(r"\{([a-z0-9_]+)\}", text):
            if hole not in found:
                found.append(hole)
    return found


def code_info(plugin: str, name: str, e: dict, schema=1) -> dict:
    """The ``CodeInfo`` of ``<plugin>/<name>`` from its ``[errors]`` entry,
    with the defaults the host reads it with. ``schema`` is the manifest's:
    below 4 the entry is plugin API 2."""

    def text(key: str) -> str:
        value = e.get(key)
        return value if isinstance(value, str) else ""

    def words(key: str) -> list[str]:
        value = e.get(key)
        return [w for w in value if isinstance(w, str)] if isinstance(value, list) else []

    if not isinstance(schema, int) or schema < 4:
        # API 2: what h7-server plugin migrate writes for it.
        message, help_ = text("message"), text("help")
        found = {
            "title": first_sentence(message),
            "message": message,
            "next": help_,
            "fix": help_,
            "doc": "",
            "class": "plugin",
            "severity": text("level") or "error",
            "fixer": "author",
            "retry": "no",
            "show": "message",
            "fields": holes(message, help_),
            "deprecated": None,
            "replaces": [],
        }
    else:
        retry = text("retry") or "no"
        found = {
            "title": text("title"),
            "message": text("message"),
            "next": text("next"),
            "fix": text("fix"),
            "doc": text("doc"),
            "class": text("class"),
            "severity": text("severity"),
            "fixer": text("fixer") or "author",
            # H7 never retries a plugin's call for it: auto reads as yes.
            "retry": "yes" if retry == "auto" else retry,
            "show": text("show") or "message",
            "fields": words("fields"),
            "deprecated": text("deprecated") or None,
            "replaces": words("replaces"),
        }
    return {
        "code": f"{plugin}/{name}",
        "area": plugin,
        **found,
        "since": "",
        "renamed_to": None,
        "link": None,
        "caller_fault": False,
        "retired": None,
    }


def codes(manifest: dict) -> list[dict]:
    """The ``CodeInfo`` of each code the manifest declares, by name."""
    found = manifest.get("errors")
    if not isinstance(found, dict):
        return []
    plugin = str(manifest.get("name", ""))
    schema = manifest.get("schema", 1)
    return [
        code_info(plugin, name, e, schema)
        for name, e in sorted(found.items())
        if isinstance(e, dict) and not name.startswith("x-")
    ]


def version_entry(folder: Path, manifest: dict, default: bool = False) -> dict:
    """Every key the author sets, so a key the index does not know yet
    (services, categories) is kept too; then the normalized ones."""
    files = core.read_dir(folder)
    # From the folder's own files, so a changelog path cannot leave it.
    changelog = manifest.get("changelog")
    log = files.get(core.changelog_path(changelog if isinstance(changelog, str) else None))
    notes = core.release_notes(log, str(manifest.get("version"))) if log is not None else None
    if notes is None and default:
        notes = "See H7's changelog."  # a default's notes are H7's
    schema_1 = manifest.get("schema", 1) == 1
    skipped = NOT_COPIED | SCHEMA_1 if schema_1 else NOT_COPIED
    found = {key: value for key, value in manifest.items() if key not in skipped}
    if schema_1:
        found["authors"] = [manifest["author"]] if isinstance(manifest.get("author"), str) else []
        found["h7"] = {"api": "^1", "min": manifest.get("min_h7")}
    else:
        found["h7"] = dict(manifest.get("h7") or {})
    found.update(
        {
            "description": manifest.get("description", ""),
            "authors": found.get("authors", []),
            "keywords": manifest.get("keywords", []),
            "license": manifest.get("license"),
            "repository": manifest.get("repository"),
            "dependencies": dependencies(manifest),
            "optional": optional(manifest),
            "conflicts": dict(manifest.get("conflicts") or {}),
            "permissions": permissions(manifest),
            "codes": codes(manifest),
            "notes": notes,
            "files": sorted(files),
            "hash": core.hash_files(files),
            "signature": None,
            "attestation": None,
            "commit": None,
        }
    )
    return found


def entry(folder: Path, manifest: dict, registry: dict) -> dict:
    tier = registry["tier"]
    if tier == "community" and registry.get("verified"):
        tier = "verified"
    version = manifest.get("version")
    default = registry.get("default", False)
    found = {
        "tier": tier,
        "trust": trust(registry),
        "default": default,
        "yanked": dict(registry.get("yanked", {})),
        "latest": version,
        "versions": {version: version_entry(folder, manifest, default)},
    }
    # Per build (contract spec 9.3): each build has its own `[h7] min`.
    found["versions"][version]["starts_on"] = starts_on(manifest, registry)
    for key in ("h7", "incompatible", "reason"):
        if key in registry:
            found[key] = registry[key]
    return found


def published(old: dict, name: str) -> dict:
    """The entry ``old`` (the last published index's plugins) has for
    ``name``, or {}."""
    found = old.get(name)
    return found if isinstance(found, dict) else {}


def build(
    root: Path, previous: dict | None = None, compat: dict | None = None, signed: dict | None = None
) -> dict:
    """The index, with the older versions of ``previous`` (the last
    published index) kept; call :func:`problems` and
    :func:`previous_problems` first. A removed plugin the previous index
    lists keeps its latest and versions there, so it cannot come back
    lower or with other files. ``compat`` (compat.json) sets each
    version's ``works_with`` and feeds the quality ladder. ``signed``
    (:func:`signed_checks`) gives the trust cards their scan and
    provenance."""
    entries, _, _ = read_registry(root)
    manifests, _ = read_manifests(root)
    old = (previous or {}).get("plugins", {})
    old = old if isinstance(old, dict) else {}
    plugins = {}
    for name in sorted(entries):
        if name not in manifests:
            continue
        plugin = entry(root / PLUGINS / name, manifests[name], entries[name])
        add_quality(root, root / PLUGINS / name, manifests[name], plugin, compat)
        plugin["trust_card"] = trust_card(root, root / PLUGINS / name, manifests[name], plugin["tier"])
        kept = published(old, name).get("versions")
        kept = kept if isinstance(kept, dict) else {}
        plugin["versions"] = {**kept, **plugin["versions"]}
        plugins[name] = plugin
    if compat is not None:
        add_works_with(plugins, compat)
    for name, plugin in plugins.items():
        latest = plugin["versions"][plugin["latest"]]
        card_checks(plugin["trust_card"], latest)
        published_checks(plugin["trust_card"], latest, (signed or {}).get((name, plugin["latest"])))
    for name, reason in sorted(removed(root).items()):
        was = published(old, name)
        if name in plugins or not was:
            continue
        versions = was.get("versions")
        plugins[name] = {
            "removed": reason,
            "latest": was.get("latest"),
            "versions": versions if isinstance(versions, dict) else {},
        }
    return {"format": FORMAT, "plugins": plugins, "signature": None}


def add_quality(root: Path, folder: Path, manifest: dict, plugin: dict, compat: dict | None) -> None:
    """Sets ``quality`` on the version ``plugin`` builds from ``folder``.
    The scope rules come from ``root``, the tree being built."""
    version = manifest.get("version")
    results = ((compat or {}).get("plugins") or {}).get(folder.name) or {}
    results = results.get(version) if isinstance(results, dict) else None
    passed = quality.checks(folder, manifest, results if isinstance(results, dict) else None, root=root)
    plugin["versions"][version]["quality"] = quality.tier(passed)


@cache
def hook_scopes(folder: Path) -> dict[str, str]:
    """{hook point key: the scope it needs, ``<key>:<scope>``}, from the
    schema's ``[hooks.<key>]`` tables under ``folder``."""
    found = {}
    for path in sorted(folder.glob("*.toml")):
        try:
            data = tomllib.loads(path.read_text(encoding="utf-8"))
        except (OSError, tomllib.TOMLDecodeError):
            continue
        hooks = data.get("hooks")
        for key, hook in (hooks if isinstance(hooks, dict) else {}).items():
            if isinstance(hook, dict) and isinstance(hook.get("scope"), str):
                found[key] = hook["scope"]
    return found


def presets(folder: Path) -> list[tuple[str, list[str]]]:
    """Each ACP preset in ``folder/backends/``: its program and arguments."""
    found = []
    for path in sorted((folder / PRESETS).glob("*.toml")):
        try:
            data = tomllib.loads(path.read_text(encoding="utf-8"))
        except (OSError, tomllib.TOMLDecodeError):
            continue
        install = data.get("install") if isinstance(data.get("install"), dict) else {}
        program = install.get("program")
        args = install.get("args")
        if isinstance(program, str) and program:
            found.append((program, [str(a) for a in args] if isinstance(args, list) else []))
    return found


def named(manifest: dict, table: str, key: str) -> list[dict]:
    """``[<table>.<name>]`` of the manifest as ``{label, detail}``, by name,
    the detail its ``key``."""
    found = manifest.get(table)
    found = found if isinstance(found, dict) else {}
    out = []
    for name in sorted(found):
        detail = found[name].get(key) if isinstance(found[name], dict) else None
        out.append({"label": name, "detail": detail if isinstance(detail, str) else ""})
    return out


def trust_card(root: Path, folder: Path, manifest: dict, tier: str) -> dict:
    """The trust card of the version in ``folder`` (plugin API v3 17.3),
    as the host builds it. Its checks start empty: :func:`card_checks`
    copies them from the version entry."""
    # gates imports build_index: read it once this file is loaded.
    from gates import grants, held, params_held

    table = grants(root)
    tools = {f"{k}:{s}" for k, s in held(manifest, table)}
    schema = root / SCHEMA if (root / SCHEMA).is_dir() else ROOT / SCHEMA
    points = hook_scopes(schema)
    hooks = manifest.get("hooks") if isinstance(manifest.get("hooks"), dict) else {}
    tools.update(points[p] for p in hooks if p in points)
    if isinstance(manifest.get("schedule"), dict) and manifest["schedule"]:
        tools.add(JOBS_SCOPE)
    if isinstance(manifest.get("context"), dict) and manifest["context"]:
        tools.add(CONTEXT_SCOPE)
    can_do = []
    for tool in sorted(tools):
        key, scope = tool.split(":", 1)
        service = table.get(key) if isinstance(table.get(key), dict) else {}
        rule = (service.get("scopes") or {}).get(scope)
        doc = rule.get("doc") if isinstance(rule, dict) else None
        if isinstance(doc, str) and doc.strip() and doc.strip() not in can_do:
            can_do.append(doc.strip())
    params = params_held(manifest, table)
    shipped = presets(folder)
    authors = manifest.get("authors")
    if not isinstance(authors, list):
        authors = [manifest["author"]] if isinstance(manifest.get("author"), str) else []
    outside = sorted({" ".join([program, *args]) for program, args in shipped})
    return {
        "name": str(manifest.get("name", folder.name)),
        "version": str(manifest.get("version", "")),
        "can_do": can_do,
        "network": sorted(params["hosts"]),
        "programs": sorted(params["programs"] | {program for program, _ in shipped}),
        "outside_sandbox": outside,
        "hooks": named(manifest, "hooks", "why"),
        "tools": named(manifest, "tools", "description"),
        "jobs": named(manifest, "schedule", "why"),
        "since": "",
        "adds": [],
        "drops": [],
        "authors": [str(a) for a in authors],
        "verified": tier in ("official", "verified"),
        "scan": "",
        "quality": "",
        "works_with": [],
        "commit": "",
        "attestation": "",
        "labels": [] if outside else ["sandboxed"],
    }


def card_checks(card: dict, version: dict) -> None:
    """Copies what the registry checked of ``version`` (its index entry)
    into ``card``: the quality tier and compat result."""
    value = version.get("quality")
    card["quality"] = value if isinstance(value, str) else ""
    passed = version.get("works_with")
    card["works_with"] = [str(v) for v in passed] if isinstance(passed, list) else []


#: What publishing records of a build, for the trust card.
SIGNED_CHECKS = ("scan", "commit", "attestation")


def published_checks(card: dict, version: dict, found: dict | None) -> None:
    """Copies the scan and provenance publishing recorded (``found``, one
    build of :func:`signed_checks`) into ``card`` when that build holds the
    files of ``version`` (its index entry)."""
    if found is None or found.get("hash") != version.get("hash"):
        return
    for key in SIGNED_CHECKS:
        if isinstance(found.get(key), str):
            card[key] = found[key]


def build_hash(data: bytes) -> str | None:
    """The content hash of a packed build, as :func:`version_entry` hashes a
    folder; None when it does not read."""
    try:
        with tarfile.open(fileobj=io.BytesIO(gzip.decompress(data)), mode="r:") as tar:
            files = {}
            for m in tar.getmembers():
                f = tar.extractfile(m) if m.isfile() and not core.clutter(m.name) else None
                if f is not None:
                    files[m.name] = f.read()
    except (OSError, tarfile.TarError, EOFError):
        return None
    return core.hash_files(files)


def signed_checks(folder: Path) -> dict[tuple[str, str], dict]:
    """What publishing recorded of each build in ``folder``, a published
    signed index: {(name, version): {hash, scan, commit, attestation}},
    ``hash`` the content hash of its build. A build that is missing or
    does not read is left out. Raises OSError or ValueError when the index
    does not read."""
    path = folder / "marketplace.json"
    if not path.is_file():
        path = folder / "index.json"
    index = json.loads(path.read_text(encoding="utf-8"))
    plugins = index.get("plugins") if isinstance(index, dict) else None
    if not isinstance(plugins, dict):
        raise ValueError(f"{path.name} has no plugins table")
    found = {}
    for name, plugin in plugins.items():
        versions = plugin.get("versions") if isinstance(plugin, dict) else None
        for version, entry in (versions if isinstance(versions, dict) else {}).items():
            sha = entry.get("sha256") if isinstance(entry, dict) else None
            if not isinstance(sha, str) or not (folder / "builds" / f"{sha.lower()}.tar.gz").is_file():
                continue
            digest = build_hash((folder / "builds" / f"{sha.lower()}.tar.gz").read_bytes())
            if digest is not None:
                found[(name, version)] = {"hash": digest, **{k: entry.get(k) for k in SIGNED_CHECKS}}
    return found


def add_works_with(plugins: dict, compat: dict) -> None:
    """Sets ``works_with`` on each version of ``plugins`` that ``compat``
    (compat.json) lists. The versions it does not list keep what they had."""
    found = compat_matrix.works_with(compat)
    for name, plugin in plugins.items():
        for version, entry in plugin.get("versions", {}).items():
            passed = found.get(name, {}).get(version)
            if passed is not None and isinstance(entry, dict):
                entry["works_with"] = passed


def below(version: str, latest) -> bool:
    try:
        return semver.parse_version(version) < semver.parse_version(latest)
    except (semver.SemverError, TypeError):
        return False


def previous_problems(root: Path, previous: dict) -> list[str]:
    """What the folders change in a published index: a version below the
    published latest, a published version with other files, a yank of a
    version the index does not list, or a published plugin dropped without
    a ``removed`` entry."""
    if previous.get("format") != FORMAT:
        return [f"the previous index has format {previous.get('format')!r}, not {FORMAT}"]
    if not isinstance(previous.get("plugins"), dict):
        return ["the previous index has no plugins table"]
    found = []
    built = build(root, previous)["plugins"]
    gone = set(removed(root))
    for name in sorted(set(previous["plugins"]) - set(built) - gone):
        found.append(
            f"{PLUGINS}/{name}: published, but gone from {PLUGINS}/;"
            f' restore it or mark it [plugins.{name}] removed = "reason" in {REGISTRY}'
        )
    for name, plugin in sorted(built.items()):
        if "removed" in plugin:
            continue
        for version in sorted(set(plugin["yanked"]) - set(plugin["versions"])):
            found.append(f"{REGISTRY}: [plugins.{name}] yanks {version}, which the index does not list")
        old = previous.get("plugins", {}).get(name)
        if not isinstance(old, dict):
            continue
        version = plugin["latest"]
        published = old.get("versions") if isinstance(old.get("versions"), dict) else {}
        same = published.get(version)
        if isinstance(same, dict) and same.get("hash") != plugin["versions"][version]["hash"]:
            found.append(f"{PLUGINS}/{name}: {version} is published with other files; raise its version")
        latest = old.get("latest")
        if below(version, latest):
            found.append(f"{PLUGINS}/{name}: {version} is below the published {latest}")
    return found


def render(index: dict) -> str:
    # default=str: a TOML date or time in a manifest becomes its text.
    return json.dumps(index, indent=2, sort_keys=True, ensure_ascii=False, default=str) + "\n"


USAGE = (
    "usage: python devtools/registry/build_index.py check"
    " | build [--out PATH] [--previous PATH] [--compat PATH] [--published DIR]"
)


def parse(
    argv: list[str], root: Path
) -> tuple[str, Path | None, Path | None, Path | None, Path | None] | None:
    if argv == ["check"]:
        return "check", None, None, None, None
    if not argv or argv[0] != "build" or len(argv) % 2 == 0:
        return None
    options = dict(zip(argv[1::2], argv[2::2]))
    if len(options) * 2 != len(argv) - 1 or set(options) - {"--out", "--previous", "--compat", "--published"}:
        return None
    out = Path(options["--out"]) if "--out" in options else root / PLUGINS / "marketplace.json"
    previous = Path(options["--previous"]) if "--previous" in options else None
    compat = Path(options["--compat"]) if "--compat" in options else None
    published = Path(options["--published"]) if "--published" in options else None
    return "build", out, previous, compat, published


def main(argv: list[str], root: Path = ROOT) -> int:
    parsed = parse(argv, root)
    if parsed is None:
        print(USAGE, file=sys.stderr)
        return 2
    command, out, previous_path, compat_path, published_path = parsed
    found = problems(root)
    previous = None
    if not found and previous_path is not None:
        try:
            previous = json.loads(previous_path.read_text(encoding="utf-8"))
        except (OSError, ValueError) as e:
            found = [f"{previous_path}: {e}"]
        else:
            if not isinstance(previous, dict):
                found = [f"{previous_path}: not a JSON object"]
            else:
                found = previous_problems(root, previous)
    compat = None
    if not found and compat_path is not None:
        try:
            compat = json.loads(compat_path.read_text(encoding="utf-8"))
            compat_matrix.works_with(compat)
        except (OSError, ValueError, compat_matrix.CompatError) as e:
            found = [f"{compat_path}: {e}"]
    signed = None
    if not found and published_path is not None:
        try:
            signed = signed_checks(published_path)
        except (OSError, ValueError) as e:
            found = [f"{published_path}: {e}"]
    if found:
        print("\n".join(found), file=sys.stderr)
        return 1
    index = build(root, previous, compat, signed)
    if command == "build":
        out.parent.mkdir(parents=True, exist_ok=True)
        out.write_text(render(index), encoding="utf-8", newline="\n")
        print(f"{out}: {len(index['plugins'])} plugins")
    else:
        print(f"{REGISTRY} ok: {len(index['plugins'])} plugins")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
