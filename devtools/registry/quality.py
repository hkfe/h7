#!/usr/bin/env python3
"""The quality ladder (plugin API v3 spec 17.8): bronze, silver or gold
for one plugin version, from checks only.

    python devtools/registry/quality.py [--compat FILE] DIR...

prints each plugin folder's tier and the checks it misses. ``--compat``
reads ``compat.json`` (``devtools/registry/compat.py``) for the compat
check. ``build_index.py build`` writes the tier into each version it
builds as ``quality``.

The checks:

- ``specs``: at least one ``tests/*.spec.luau``, and when the compat
  matrix ran them, they passed on at least one H7. ``plugins.yml`` runs
  them before a version publishes.
- ``docs``: a ``README.md`` that mentions every setting, action, command
  and tool the manifest declares (the publish gate's docs check).
- ``health``: a ``src/health.luau`` (spec 16.3).
- ``exports``: no ``[exports]``, or a ``src/exports.luau`` that declares
  ``export type Exports``, the type other plugins get (spec 13).
- ``scopes``: no named scope in ``[services]`` that the code does not
  need: each one is needed by a member the code reads or calls. ``git``
  ``write`` for code that only reads status is one too many; ``read``
  is enough. A member that needs a scope only for some values
  (``Session:SetMode("bypassPermissions")`` needs sessions ``bypass``)
  counts as needing it, as the value can come at run time. A scope that
  no member is known to need is never counted against the plugin, as the
  check cannot tell.
- ``compat``: its specs passed on the newest H7 release the matrix ran
  them on.

The tiers:

- bronze: specs and docs;
- silver: bronze, and health, exports and scopes;
- gold: silver, and compat.

A version that misses a bronze check has no tier.

Which member needs which scope comes from the frozen v1 API bundle
(``devtools/docs/types/h7.d.luau``, its ``@scope`` tags) and the service
schema (``server/services/schema/*.toml``, each call's ``requires.tool``).
The scope names are ``SCOPES``, a copy of the host's scope vocabulary.

Standard library only (Python 3.11+, for ``tomllib``).
"""

from __future__ import annotations

import json
import re
import sys
import tomllib
from dataclasses import dataclass
from functools import cache
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "packaging"))
# For gates, which checks the docs.
sys.path.insert(0, str(Path(__file__).resolve().parent))

from h7pkg import semver  # noqa: E402

BUNDLE = "devtools/docs/types/h7.d.luau"
SCHEMA = "server/services/schema"

TIERS = ("bronze", "silver", "gold")
#: The checks each tier needs on top of the one below it.
LADDER = {
    "bronze": ("specs", "docs"),
    "silver": ("health", "exports", "scopes"),
    "gold": ("compat",),
}
CHECKS = tuple(check for tier in TIERS for check in LADDER[tier])

#: The named 0.5 scopes a plugin may declare, by service key. A copy of
#: the 0.5 table in server/plugins/host/src/manifest/parse/services.rs
#: (test_quality checks it stays so).
SCOPES: dict[str, tuple[str, ...]] = {
    "agents": ("read", "start"),
    "approvals": ("observe", "narrow"),
    "backends": ("hooks",),
    "chat": ("read", "write"),
    "clipboard": ("read",),
    "git": ("read", "write", "remote"),
    "history": ("usage", "read"),
    "plugins": ("manage",),
    "sessions": ("read", "drive", "swap", "bypass"),
    "theme": ("define",),
    "windows": ("drive",),
}
#: Objects whose members need a scope of the service that owns them.
OBJECTS = {"Session": "sessions", "Window": "windows"}


@dataclass(frozen=True)
class Need:
    """``owner.member`` needs ``key`` scope ``scope``. A service owner is
    reached through its handle; an object owner through any value."""

    owner: str
    member: str
    key: str
    scope: str
    service: bool


def code_name(key: str) -> str:
    """A service's name in code: ``sessions`` is ``Sessions``."""
    return key[:1].upper() + key[1:]


def pascal(name: str) -> str:
    """A schema call's name in code: ``add_worktree`` is ``AddWorktree``."""
    return "".join(part[:1].upper() + part[1:] for part in name.split("_"))


def bundle_needs(text: str) -> list[Need]:
    """The ``@scope`` tags of the frozen v1 API bundle. A tag names a scope
    of its owner's service (``read``) or of another (``sessions.read``),
    and may hold only for a value (``bypass if mode is "bypassPermissions"``),
    which counts as always. A tag for a parameter (``hosts``) is not a scope and is left out."""
    names = {code_name(key): key for key in SCOPES}
    found = []
    owner, tags = None, []
    for line in map(str.strip, text.splitlines()):
        if line.startswith("declare extern type ") and line.endswith(" with"):
            owner, tags = line[len("declare extern type ") : -len(" with")], []
        elif line == "end":
            owner, tags = None, []
        elif line.startswith("--- @scope "):
            tags.append(line[len("--- @scope ") :])
        elif not line.startswith("---"):
            name = line.removeprefix("function ")
            member = re.match(r"[A-Za-z_]\w*", name)
            if owner and member:
                for tag in tags:
                    scope = tag.partition(" if ")[0]
                    key, _, scope = scope.strip().rpartition(".")
                    key = key or names.get(owner) or OBJECTS.get(owner)
                    if key in SCOPES and scope in SCOPES[key]:
                        found.append(Need(owner, member.group(), key, scope, owner in names))
            tags = []
    return found


def schema_needs(schema: dict) -> list[Need]:
    """The calls of one service schema file that need a named scope of
    their service: ``requires = { tool = "git:read" }``."""
    service = schema.get("service")
    if not isinstance(service, dict) or service.get("key") not in SCOPES:
        return []
    key, name = service["key"], str(service.get("name", code_name(service["key"])))
    found = []
    for call, table in (schema.get("calls") or {}).items():
        tool = ((table or {}).get("requires") or {}).get("tool")
        if isinstance(tool, str) and tool.startswith(f"{key}:") and tool[len(key) + 1 :] in SCOPES[key]:
            found.append(Need(name, pascal(call), key, tool[len(key) + 1 :], True))
    return found


@cache
def needs(root: Path = ROOT) -> tuple[Need, ...]:
    """Every member that needs a named scope, from the bundle and the
    schema under ``root``."""
    found = []
    bundle = root / BUNDLE
    if bundle.is_file():
        found += bundle_needs(bundle.read_text(encoding="utf-8"))
    for path in sorted((root / SCHEMA).glob("*.toml")):
        try:
            found += schema_needs(tomllib.loads(path.read_text(encoding="utf-8")))
        except (ValueError, UnicodeDecodeError):
            continue
    # Reading a handle's `.Session` (an Invocation's, a Window's) needs
    # sessions read, as `h7 plugin check` counts it.
    found.append(Need("*", "Session", "sessions", "read", False))
    return tuple(found)


LONG = re.compile(r"\[(=*)\[")


def strip(src: str) -> tuple[str, str]:
    """``src`` without comments, and without comments or the text of its
    strings (each string becomes ``""``)."""
    no_comments, code = [], []
    i = 0
    while i < len(src):
        if src.startswith("--", i):
            long = LONG.match(src, i + 2)
            if long:
                end = src.find(f"]{long.group(1)}]", long.end())
                i = len(src) if end < 0 else end + len(long.group(1)) + 2
            else:
                end = src.find("\n", i)
                i = len(src) if end < 0 else end
            continue
        c = src[i]
        long = LONG.match(src, i) if c == "[" else None
        if long:
            end = src.find(f"]{long.group(1)}]", long.end())
            end = len(src) if end < 0 else end + len(long.group(1)) + 2
        elif c in "\"'`":
            end = i + 1
            while end < len(src) and src[end] != c and src[end] != "\n":
                end += 2 if src[end] == "\\" else 1
            end = min(end + 1, len(src))
        else:
            no_comments.append(c)
            code.append(c)
            i += 1
            continue
        no_comments.append(src[i:end])
        code.append('""')
        i = end
    return "".join(no_comments), "".join(code)


HANDLE = re.compile(r"\blocal\s+([A-Za-z_]\w*)\s*(?::[^=\n]*)?=\s*h7\s*:\s*GetService\s*\(?\s*[\"'](\w+)[\"']")
CHAINED = re.compile(r"\bh7\s*:\s*GetService\s*\(?\s*[\"'](\w+)[\"']\s*\)?\s*[.:]\s*([A-Za-z_]\w*)")
# A lookahead, so `a.b.c` gives both `a.b` and `b.c`.
ACCESS = re.compile(r"(?=(?:\b([A-Za-z_]\w*)|[)\]])\s*[.:]\s*([A-Za-z_]\w*))")


def accesses(folder: Path, manifest: dict) -> set[tuple[str, str]]:
    """The members the plugin's code reads or calls, as (service name, or
    the name it has for a value that is not a service handle, member).
    Specs and types are not counted. A
    ``[load] on`` trigger ``event:Sessions.TurnEnded`` reads that signal."""
    found: set[tuple[str, str]] = set()
    for path in sorted(folder.rglob("*.luau")):
        rel = path.relative_to(folder).parts
        if rel[0] in ("tests", "types"):
            continue
        no_comments, code = strip(path.read_text(encoding="utf-8", errors="replace"))
        handles = {local: name for local, name in HANDLE.findall(no_comments)}
        for name, member in CHAINED.findall(no_comments):
            found.add((name, member))
        for receiver, member in ACCESS.findall(code):
            found.add((handles.get(receiver, receiver), member))
    load = manifest.get("load")
    for trigger in (load.get("on") if isinstance(load, dict) else None) or []:
        if isinstance(trigger, str) and trigger.startswith("event:"):
            service, _, signal = trigger[len("event:") :].partition(".")
            found.add((service, signal))
    return found


def declared_scopes(manifest: dict) -> dict[str, list[str]]:
    """{service key: its named scopes} from ``[services]``."""
    found = {}
    for key, value in (manifest.get("services") or {}).items():
        if isinstance(value, dict) and isinstance(value.get("scopes"), list):
            found[key] = [str(scope) for scope in value["scopes"]]
    return found


def extra_scopes(folder: Path, manifest: dict, root: Path = ROOT) -> list[str]:
    """The declared scopes no member the code uses needs, as ``key
    scope``."""
    used = accesses(folder, manifest)
    services = {code_name(key) for key in SCOPES}
    needed: dict[str, set[str]] = {}
    known: dict[str, set[str]] = {}
    for need in needs(root):
        known.setdefault(need.key, set()).add(need.scope)
        if need.service:
            hit = (need.owner, need.member) in used
        else:
            hit = any(member == need.member and owner not in services for owner, member in used)
        if hit:
            needed.setdefault(need.key, set()).add(need.scope)
    found = []
    for key, scopes in sorted(declared_scopes(manifest).items()):
        for scope in sorted(set(scopes)):
            # Unknown to the vocabulary, or no member is known to need it:
            # the check cannot tell.
            if scope not in SCOPES.get(key, ()) or scope not in known.get(key, set()):
                continue
            if scope not in needed.get(key, set()):
                found.append(f"{key} {scope}")
    return found


def compat_green(results: dict | None) -> bool:
    """Whether the specs passed on the newest H7 release the matrix ran
    them on. ``results`` is the version's {H7: result} in compat.json."""
    releases = []
    for h7, result in (results or {}).items():
        try:
            version = semver.Version.parse(h7)
        except (semver.SemverError, TypeError, AttributeError):
            continue
        if not version.pre:
            releases.append((version, result))
    return bool(releases) and max(releases, key=lambda r: r[0])[1] == "pass"


def checks(folder: Path, manifest: dict, results: dict | None = None, root: Path = ROOT) -> dict[str, bool]:
    """{check: passed} for the plugin in ``folder``. ``results`` is its
    version's {H7: result} in compat.json, or None when the matrix has
    not run its specs."""
    # gates imports build_index, which imports this file.
    from gates import readme_problems

    specs = any((folder / "tests").glob("*.spec.luau")) if (folder / "tests").is_dir() else False
    if results:
        specs = specs and "pass" in results.values()
    exports = True
    if "exports" in manifest:
        path = folder / "src" / "exports.luau"
        text = strip(path.read_text(encoding="utf-8", errors="replace"))[0] if path.is_file() else ""
        exports = re.search(r"(?m)^\s*export\s+type\s+Exports\b", text) is not None
    return {
        "specs": specs,
        "docs": not readme_problems(folder, manifest),
        "health": (folder / "src" / "health.luau").is_file(),
        "exports": exports,
        "scopes": not extra_scopes(folder, manifest, root),
        "compat": compat_green(results),
    }


def tier(passed: dict[str, bool]) -> str | None:
    """The highest tier whose checks, and those of every tier below it,
    all passed; None below bronze."""
    found = None
    for name in TIERS:
        if not all(passed.get(check) for check in LADDER[name]):
            break
        found = name
    return found


USAGE = "usage: python devtools/registry/quality.py [--compat FILE] DIR..."


def main(argv: list[str]) -> int:
    compat = {}
    if argv[:1] == ["--compat"]:
        if len(argv) < 2:
            print(USAGE, file=sys.stderr)
            return 2
        try:
            compat = json.loads(Path(argv[1]).read_text(encoding="utf-8")).get("plugins", {})
        except (OSError, ValueError, AttributeError) as e:
            print(f"{argv[1]}: {e}", file=sys.stderr)
            return 1
        argv = argv[2:]
    if not argv:
        print(USAGE, file=sys.stderr)
        return 2
    for folder in map(Path, argv):
        try:
            manifest = tomllib.loads((folder / "plugin.toml").read_text(encoding="utf-8"))
        except (OSError, ValueError, UnicodeDecodeError) as e:
            print(f"{folder}: {e}", file=sys.stderr)
            return 1
        name, version = manifest.get("name", folder.name), manifest.get("version")
        results = (compat.get(name) or {}).get(version) if isinstance(compat, dict) else None
        passed = checks(folder, manifest, results)
        missed = [check for check in CHECKS if not passed[check]]
        line = f"{name} {version}: {tier(passed) or 'no tier'}"
        if missed:
            line += f" (misses {', '.join(missed)})"
        print(line)
        for scope in extra_scopes(folder, manifest):
            print(f"  scopes: no code needs {scope}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
