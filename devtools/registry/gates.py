#!/usr/bin/env python3
"""The publish gates for a changed `plugins/<name>/` (spec 14.2).

    gates.py changed --files FILE [--outputs FILE]
        Print the plugins a change touches, one per line. FILE holds the
        changed paths, one per line. A change to the gates themselves
        (this file, plugins.yml, the fixture) that touches no plugin
        prints the fixture plugins instead, so they run on their own
        pull request. Writes `root=DIR` and `names=...` to --outputs
        (for $GITHUB_OUTPUT): DIR holds the plugins/ to check.
    gates.py starts [--root DIR]
        Print plugins/<name> for each plugin of plugins/registry.toml that
        is not removed or marked `incompatible`, one per line: the ones
        `h7-server plugin check --strict` must pass (contract spec 9.3).
    gates.py check --base DIR [--root DIR] [--outputs FILE] [--summary FILE] NAME...
        Run the gates below on each plugin. DIR is a copy of the base
        branch's tree (at least its plugins/, and its
        server/services/schema/gen/grants.json when it has one: the scopes
        come from there); a plugin missing there is a first publish.
        Prints one line per problem and `ok NAME` for a clean plugin, and
        exits 1 on any problem. Writes `needs_review=true|false`
        to FILE (for $GITHUB_OUTPUT) and a Markdown table to --summary.
    gates.py approved --reviews FILE --head SHA [--root DIR]
                      [--author LOGIN] [--comments FILE]
        Exit 0 when a maintainer (an owner of the `/plugins/` line in
        .github/CODEOWNERS) approved commit SHA: with an approving review
        of SHA, with a `/approve SHA` comment (7 or more of its leading
        hex digits) or by being the author (GitHub refuses a review of
        your own pull request). FILE is the pull request's reviews, and
        --comments its issue comments, as the GitHub API lists them.

The gates here need no H7 build:

- name: not a page of h7.adam.lol/docs/plugins (a guide, the index, api,
  components or directory), where the plugin's own page would also be;
- tests: at least one tests/*.spec.luau (plugins.yml runs them);
- docs: a README.md that mentions every setting, action (`[keys.*]`),
  command and tool the manifest declares;
- screenshots: a plugin with the UI service has a .png or .gif in
  assets/, at most 2 MiB each and 8 MiB in all;
- semver: the version is above the base's. The bump comes from the
  grant diff (plugin API v3 17.2), the one the host shows on update: a
  sensitive addition needs a breaking bump (Cargo's rule: below 1.0 the
  minor), and any other change to the services, their scopes or
  parameters, or the hook points a minor one. Sensitive is a new scope
  marked sensitive or asked at install, a new host or program the grant
  holds, a new path outside the plugin's own `$data`, or a new hook
  point. A plugin holds a service's
  basic scopes and the ones it lists in `scopes`, with what they imply
  (contract spec 7.3).
  The tools service's parameters are the [tools.<name>] tables and their
  read_only flags, so a new tool or a read_only flip counts;
- codes: every `[errors.<code>]` of a plugin API 3 manifest (schema 4)
  has the keys error codes spec 8.1 requires, with words it knows, no key
  only H7 may use (6.7 rule 8), and a field for every `{hole}` and `once`
  name. A code the base declares and the head does not needs a `replaces`
  naming it in the head, or a breaking bump, like a removed export (L9).
  `plugin check` holds the code to the other rules of 6.7;
- changelog: CHANGELOG.md has an entry for the version;
- codeowners: a community plugin has its own /plugins/<name>/ line;
- scopes: no listed scope that is not grantable, such as Plugins
  `manage`, and none the plugin's tier may not hold (a scope's `tiers`);
- tokens: no path parameter starts with a token the plugin's tier may not
  use (a param's `token_tiers`, spec 9.2: `$home` in files read or write
  needs Verified or Official). The tier comes from the base's
  plugins/registry.toml when it has the plugin (a community entry with
  `verified = true` is Verified), else the head's, else community.
- levels: no call in src/ whose level is `proposed`, and no `internal`
  one whose `internal_for` does not name the plugin (plugin API v3 16.5).
  A call is seen on a local from `h7:GetService("<Name>")` or straight
  off it; a handle passed elsewhere is not followed (`plugin check` and
  the host check every call again).

Warnings name what a plugin should fix but do not fail the gates:

- eager: `[load] eager = true` without `eager_why` (plugin API v3 12).
  A plugin that loads at start says why; most plugins need no `[load]`.
  A schema 3 manifest is told to move to schema 4 first: only schema 4
  has `eager_why`.

Scopes, their sensitivity and tiers, the params' token tiers and the
calls' levels come from the generated server/services/schema/gen/grants.json of the base,
so a change cannot lower them for itself. A base without one (from
before the file) uses this checkout's.

A schema 1 or 2 plugin that plugins/registry.toml marks `default = true`,
H7's own not yet ported, whose versions follow H7's, gets only the review
gate; the other gates run when plan M8 ports it to schema 3.

A first publish, a new service, a new scope, a new parameter value and a
new hook point need a maintainer's review: plugins.yml labels the pull request
`needs-review` and its review job fails until a maintainer approves
(or a maintainer is the author).
`h7-server plugin check` (the 0.6 plugin host's check) and `h7-server plugin
test` (its specs against a fake H7) run in plugins.yml.

Manifests of schema 1 and 2 have no `[services]`: their permissions count
as the services until the plugins are ported (plan M2.1, M8).
"""

from __future__ import annotations

import argparse
import json
import re
import sys
import tomllib
from dataclasses import dataclass, field
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "packaging"))
sys.path.insert(0, str(Path(__file__).resolve().parent))

from build_index import permissions  # noqa: E402
from h7pkg import core, semver  # noqa: E402

PLUGINS = "plugins"
CODEOWNERS = ".github/CODEOWNERS"
# A plugin that passes every gate: plugins.yml checks it when the gates
# change but no plugin does, so a change to them runs them.
FIXTURE = "devtools/registry/fixture"
GATES_ITSELF = (
    "devtools/registry/gates.py",
    "devtools/registry/scan.py",
    "devtools/registry/analytics_hosts.txt",
    ".github/workflows/plugins.yml",
    f"{FIXTURE}/",
    # What the gates and the strict check read: a change to either can
    # break a plugin that did not change.
    "server/services/schema/gen/grants.json",
    "plugins/registry.toml",
)
# `/approve <sha>` at the start of a line of a maintainer's comment.
APPROVE = re.compile(r"^/approve[ \t]+([0-9a-f]{7,40})\b", re.MULTILINE)
MIB = 1024 * 1024
SHOT_MAX = 2 * MIB
SHOTS_MAX = 8 * MIB
SHOT_SUFFIXES = (".png", ".gif")
# Keys of a service table that are not scopes or parameters.
NOT_PARAMS = {"version", "why", "scopes"}
# The generated scope table (contract spec 7.2), committed.
GRANTS = "server/services/schema/gen/grants.json"
# The words a plugin's [errors.<code>] keys take (error codes spec 8.1).
# `h7` is H7's own class, and `fatal` and fixer `h7` are H7's alone (6.7
# rules 1 and 8).
CLASSES = {"input", "grant", "config", "setup", "network", "backend", "plugin", "state", "limit", "transient", "info"}
SEVERITIES = {"info", "warn", "error"}
FIXERS = {"person", "author", "none"}
RETRIES = {"no", "yes", "auto"}
SHOWS = {"message", "title", "log"}
# Keys a plugin code may not have: only H7 ends a session or the process.
H7_ONLY = ("caller_fault", "link")
# A `{name}` hole in a code's texts.
HOLE = re.compile(r"\{([^{}]*)\}")
# A Luau comment: a long one (`--[[ .. ]]`, `--[==[ .. ]==]`) or one to the
# end of the line.
LONG_COMMENT = re.compile(r"--\[(=*)\[.*?\]\1\]", re.S)
LINE_COMMENT = re.compile(r"--[^\n]*")
# A service handle held in a local: `local Threads = h7:GetService("Threads")`.
HANDLE = re.compile(r"\blocal\s+(\w+)\s*(?::[^=\n]*)?=\s*h7\s*:\s*GetService\(\s*[\"'](\w+)[\"']\s*\)")
# A call straight off `h7:GetService("<Name>")`, or on a local.
CALL = re.compile(r"(?:h7\s*:\s*GetService\(\s*[\"'](\w+)[\"']\s*\)|\b(\w+))\s*:\s*(\w+)\s*\(")


@dataclass
class Result:
    problems: list[str] = field(default_factory=list)
    review: list[str] = field(default_factory=list)
    warnings: list[str] = field(default_factory=list)


def changed(files: list[str]) -> list[str]:
    """The plugin folders `files` touch, sorted."""
    names = set()
    for path in files:
        parts = path.replace("\\", "/").split("/")
        if len(parts) >= 3 and parts[0] == PLUGINS and parts[1]:
            names.add(parts[1])
    return sorted(names)


def targets(files: list[str]) -> tuple[str, list[str]]:
    """(root, plugins) to gate: the changed plugins of the repo, else the
    fixture's when the gates changed, else none."""
    names = changed(files)
    if names:
        return ".", names
    paths = [p.replace("\\", "/") for p in files]
    if any(p == g or (g.endswith("/") and p.startswith(g)) for p in paths for g in GATES_ITSELF):
        folder = ROOT / FIXTURE / PLUGINS
        return FIXTURE, sorted(p.name for p in folder.iterdir() if p.is_dir())
    return ".", []


def read_manifest(folder: Path) -> dict | None:
    path = folder / "plugin.toml"
    if not path.is_file():
        return None
    return tomllib.loads(path.read_text(encoding="utf-8"))


def services(manifest: dict) -> dict[str, dict]:
    """{service: {scope or parameter: sorted values}}: what a plugin may do,
    without version ranges and `why`."""
    if "services" in manifest:
        declared = manifest.get("services") or {}
    else:
        declared = permissions(manifest)
    found = {}
    for name, value in declared.items():
        table = {}
        if isinstance(value, dict):
            for key, item in value.items():
                if key == "scopes":
                    table["scopes"] = sorted(map(str, item or []))
                elif key not in NOT_PARAMS:
                    table[key] = sorted(map(str, item)) if isinstance(item, list) else [str(item)]
            if "scopes" in table and not table["scopes"]:
                del table["scopes"]
        found[name] = table
    if "tools" in found:
        found["tools"].update(agent_tools(manifest))
    return found


def agent_tools(manifest: dict) -> dict[str, list[str]]:
    """The tools service's parameters, which come from the top-level
    `[tools.<name>]` tables: every tool, and the read_only ones the user
    allows without asking."""
    tables = manifest.get("tools")
    tables = tables if isinstance(tables, dict) else {}
    read_only = [name for name, t in tables.items() if isinstance(t, dict) and t.get("read_only") is True]
    return {"tools": sorted(tables), "read_only": sorted(read_only)}


def grants(root: Path) -> dict[str, dict]:
    """{service key: its grants.json entry}: from the base tree `root` when
    it has grants.json, so a change cannot lower a scope for itself, else
    from this checkout's."""
    path = root / GRANTS
    if not path.is_file():
        path = ROOT / GRANTS
    found = json.loads(path.read_text(encoding="utf-8")).get("services")
    return found if isinstance(found, dict) else {}


def methods(root: Path) -> dict[str, dict]:
    """{`<key>.<call>`: its grants.json entry}, from the base tree as
    `grants` reads it."""
    path = root / GRANTS
    if not path.is_file():
        path = ROOT / GRANTS
    found = json.loads(path.read_text(encoding="utf-8")).get("methods")
    return found if isinstance(found, dict) else {}


def snake(name: str) -> str:
    """`ListPage` as the schema names it: `list_page`."""
    return re.sub(r"(?<!^)(?=[A-Z])", "_", name).lower()


def luau_code(text: str) -> str:
    """`text` without its comments; line breaks stay, so lines count as
    before."""
    text = LONG_COMMENT.sub(lambda m: "\n" * m.group(0).count("\n"), text)
    return LINE_COMMENT.sub("", text)


def level_problems(folder: Path, name: str, table: dict[str, dict]) -> list[str]:
    """The calls in the plugin's src/ the registry refuses for their level
    (plugin API v3 16.5): a `proposed` one, or an `internal` one whose
    `internal_for` does not name the plugin. `table` is `methods`."""
    src = folder / "src"
    files = sorted(src.rglob("*.luau")) if src.is_dir() else []
    problems = []
    for path in files:
        text = luau_code(path.read_text(encoding="utf-8", errors="replace"))
        handles = dict(HANDLE.findall(text))
        for m in CALL.finditer(text):
            service = m.group(1) or handles.get(m.group(2))
            if not service:
                continue
            entry = table.get(f"{snake(service)}.{snake(m.group(3))}")
            if not isinstance(entry, dict):
                continue
            level = entry.get("level")
            listed = [str(p) for p in entry.get("internal_for") or []]
            where = f"{path.relative_to(folder).as_posix()}:{text.count(chr(10), 0, m.start()) + 1}"
            call = f"{service}:{m.group(3)}"
            if level == "proposed":
                problems.append(f"levels: {where}: {call} is proposed, and the registry takes only stable calls")
            elif level == "internal" and name not in listed:
                problems.append(f"levels: {where}: {call} is internal, for {', '.join(listed)} only")
    return problems


def scopes_of(service: dict) -> dict[str, dict]:
    found = service.get("scopes") if isinstance(service, dict) else None
    return found if isinstance(found, dict) else {}


def held(manifest: dict, table: dict[str, dict]) -> set[tuple[str, str]]:
    """{(service, scope)} a plugin holds (contract spec 7.3): for each
    service it declares, the basic scopes and the ones it lists, with what
    they imply. A service or scope `table` does not know holds nothing."""
    declared = manifest.get("services") if isinstance(manifest.get("services"), dict) else {}
    found = set()
    for key, value in declared.items():
        scopes = scopes_of(table.get(key))
        listed = value.get("scopes") if isinstance(value, dict) else None
        todo = [name for name, scope in scopes.items() if scope.get("basic") is True]
        todo += [str(name) for name in listed or [] if str(name) in scopes]
        while todo:
            name = todo.pop()
            if (key, name) in found:
                continue
            found.add((key, name))
            todo += [str(n) for n in scopes[name].get("implies") or [] if str(n) in scopes]
    return found


def hooks(manifest: dict) -> set[str]:
    """The hook points a plugin declares (`[hooks.<key>]`)."""
    found = manifest.get("hooks")
    return set(found) if isinstance(found, dict) else set()


def params_held(manifest: dict, table: dict[str, dict]) -> dict[str, set[str]]:
    """{"hosts" | "programs" | "paths": {value}} a plugin's grant holds. A
    host or program counts when a scope it holds has a call of the
    service, as the host grants them (`catalog::param_tools`); a path
    always counts."""
    declared = manifest.get("services") if isinstance(manifest.get("services"), dict) else {}
    holds = held(manifest, table)
    found: dict[str, set[str]] = {"hosts": set(), "programs": set(), "paths": set()}
    for key, value in declared.items():
        if not isinstance(value, dict):
            continue
        service = table.get(key) if isinstance(table.get(key), dict) else {}
        scopes = scopes_of(service)
        calls = any(str(m).startswith(f"{key}.") for k, s in holds if k == key for m in scopes[s].get("methods") or [])
        params = service.get("params") if isinstance(service.get("params"), dict) else {}
        for name, param in params.items():
            kind = param.get("kind") if isinstance(param, dict) else None
            items = value.get(name)
            items = [str(i) for i in items] if isinstance(items, list) else []
            if kind == "paths":
                found["paths"].update(f"{key}.{name} {i}" for i in items)
            elif kind in ("hosts", "programs") and calls:
                found[kind].update(items)
    return found


def own_data(path: str) -> bool:
    """Whether a path param value is in the plugin's own folder, `$data`."""
    return path == "$data" or path.startswith("$data/")


def grant_diff(before: dict, manifest: dict, table: dict[str, dict]) -> dict:
    """The grant diff from `before` to `manifest` (plugin API v3 17.2), as
    the host computes it on update: what is added and removed, and the
    sensitive additions, each as words for a problem line."""
    old, new = held(before, table), held(manifest, table)
    old_params, new_params = params_held(before, table), params_held(manifest, table)
    added_scopes = sorted(new - old)
    diff = {
        "added_scopes": [f"{k}.{s}" for k, s in added_scopes],
        "removed_scopes": [f"{k}.{s}" for k, s in sorted(old - new)],
        "added_hooks": sorted(hooks(manifest) - hooks(before)),
        "added_tools": sorted(set(agent_tools(manifest)["tools"]) - set(agent_tools(before)["tools"])),
    }
    for kind in ("hosts", "programs", "paths"):
        diff[f"added_{kind}"] = sorted(new_params[kind] - old_params[kind])
    sensitive = []
    for k, s in added_scopes:
        rule = scopes_of(table.get(k))[s]
        if rule.get("sensitive") is True or rule.get("consent") == "install":
            sensitive.append(f"new sensitive scope {k}.{s}")
    sensitive += [f"new host {h}" for h in diff["added_hosts"]]
    sensitive += [f"new program {p}" for p in diff["added_programs"]]
    # A path in the plugin's own folder needs no yes (spec 17.5).
    sensitive += [f"new path {p}" for p in diff["added_paths"] if not own_data(p.split(" ", 1)[1])]
    # Every hook scope is sensitive (server/services/schema/local/hooks.toml).
    sensitive += [f"new hook point {p}" for p in diff["added_hooks"]]
    diff["sensitive"] = sensitive
    return diff


def token_tiers(table: dict[str, dict]) -> dict[str, dict[str, dict[str, list[str]]]]:
    """{service: {param: {token: tiers}}}: the params' token_tiers."""
    found: dict[str, dict[str, dict[str, list[str]]]] = {}
    for key, service in sorted(table.items()):
        params = service.get("params") if isinstance(service, dict) else None
        for name, param in (params if isinstance(params, dict) else {}).items():
            limits = param.get("token_tiers") if isinstance(param, dict) else None
            if limits:
                found.setdefault(key, {})[str(name)] = {str(t): [str(x) for x in tiers] for t, tiers in limits.items()}
    return found


def publish_tier(root: Path, base: Path, name: str) -> str:
    """The tier plugins/<name>/ publishes at: the base's registry.toml entry
    (which only a maintainer changes) when it has one, else the head's, else
    community. A community entry with `verified = true` is verified."""
    for tree in (base, root):
        path = tree / PLUGINS / "registry.toml"
        if not path.is_file():
            continue
        try:
            entry = tomllib.loads(path.read_text(encoding="utf-8")).get("plugins", {}).get(name)
        except tomllib.TOMLDecodeError:
            continue
        if isinstance(entry, dict) and isinstance(entry.get("tier"), str):
            if entry["tier"] == "community" and entry.get("verified") is True:
                return "verified"
            return entry["tier"]
    return "community"


def token_problems(manifest: dict, tier: str, limits: dict[str, dict[str, dict[str, list[str]]]]) -> list[str]:
    """A path parameter value that starts with a token `tier` may not use."""
    declared = manifest.get("services") if isinstance(manifest.get("services"), dict) else {}
    found = []
    for key, value in declared.items():
        if not isinstance(value, dict):
            continue
        for param, items in value.items():
            allowed = limits.get(key, {}).get(param, {})
            for item in items if isinstance(items, list) else []:
                item = str(item)
                token = re.split(r"[/\\]", item, maxsplit=1)[0]
                if item.startswith("$") and token in allowed and tier not in allowed[token]:
                    found.append(f"tokens: {key} {param} lists {item}, but a {tier} plugin may not use {token}")
    return found


def additions(old: dict[str, dict], new: dict[str, dict]) -> list[str]:
    """What `new` grants that `old` did not: the reasons for a review."""
    found = []
    for name in sorted(new):
        if name not in old:
            found.append(f"new service {name}")
            continue
        for key in sorted(new[name]):
            added = sorted(set(new[name][key]) - set(old[name].get(key, [])))
            if not added:
                continue
            if key == "scopes":
                found.extend(f"new scope {name}.{scope}" for scope in added)
            else:
                found.append(f"new {name}.{key}: {', '.join(added)}")
    return found


def minor_bump(v: semver.Version) -> str:
    return f"{v.major}.{v.minor + 1}.0"


def breaking_bump(v: semver.Version) -> str:
    if v.major:
        return f"{v.major + 1}.0.0"
    if v.minor:
        return f"0.{v.minor + 1}.0"
    return f"0.0.{v.patch + 1}"


def at_least(head: semver.Version, floor: str) -> bool:
    return head.precedence(semver.Version.parse(floor)) >= 0


def readme_problems(folder: Path, manifest: dict) -> list[str]:
    readme = folder / "README.md"
    if not readme.is_file():
        return ["docs: no README.md"]
    text = readme.read_text(encoding="utf-8")
    problems = []
    for kind, table in (("setting", "settings"), ("action", "keys"), ("command", "commands"), ("tool", "tools")):
        entries = manifest.get(table)
        if not isinstance(entries, dict):
            continue
        for name in entries:
            if not re.search(rf"(?<![\w-]){re.escape(name)}(?![\w-])", text):
                problems.append(f"docs: README.md does not mention the {kind} {name}")
    return problems


def load_warnings(manifest: dict) -> list[str]:
    """`[load] eager = true` without `eager_why` (plugin API v3 12)."""
    load = manifest.get("load")
    if not isinstance(load, dict) or load.get("eager") is not True:
        return []
    schema = manifest.get("schema", 1)
    if isinstance(schema, int) and schema < 4:
        # eager_why is a schema 4 key: schema 3 refuses it.
        return [
            f"eager: [load] eager = true in a schema {schema} manifest: move it to schema 4 "
            "and add eager_why to say why it loads at start, "
            "or drop eager and let its commands, keys and tools load it"
        ]
    why = load.get("eager_why")
    if isinstance(why, str) and why.strip():
        return []
    return [
        "eager: [load] eager = true has no eager_why: say why it loads at start, "
        "or drop eager and let its commands, keys and tools load it"
    ]


def screenshot_problems(folder: Path, ui: bool) -> list[str]:
    assets = folder / "assets"
    shots = sorted(p for p in assets.iterdir() if p.is_file() and p.suffix.lower() in SHOT_SUFFIXES) if assets.is_dir() else []
    problems = []
    if ui and not shots:
        problems.append("screenshots: a plugin with the UI service needs a .png or .gif in assets/")
    total = 0
    for shot in shots:
        size = shot.stat().st_size
        total += size
        if size > SHOT_MAX:
            problems.append(f"screenshots: assets/{shot.name} is over 2 MiB")
    if total > SHOTS_MAX and not any("is over 2 MiB" in p for p in problems):
        problems.append("screenshots: assets/ is over 8 MiB")
    return problems


def semver_problems(manifest: dict, before: dict | None, table: dict[str, dict]) -> list[str]:
    text = str(manifest.get("version", ""))
    try:
        head = semver.Version.parse(text)
    except semver.SemverError as e:
        return [f"semver: version {text} is not semver ({e})"]
    if before is None:
        return []
    try:
        base = semver.Version.parse(str(before.get("version", "")))
    except semver.SemverError as e:
        # Fail closed: without a base the bump rules cannot be checked.
        return [f"semver: the base version {before.get('version')} is not semver ({e}), so the bump cannot be checked"]
    if head.precedence(base) <= 0:
        return [f"semver: version {text} is not above {before.get('version')}"]
    diff = grant_diff(before, manifest, table)
    for what in diff["sensitive"]:
        if not at_least(head, breaking_bump(base)):
            return [f"semver: {what}: {text} needs at least {breaking_bump(base)}"]
    if at_least(head, minor_bump(base)):
        return []
    if services(before) != services(manifest):
        return [f"semver: services, scopes or parameters changed: {text} needs at least {minor_bump(base)}"]
    if hooks(before) != hooks(manifest):
        return [f"semver: hook points changed: {text} needs at least {minor_bump(base)}"]
    return []


def declared_codes(manifest: dict) -> dict[str, dict]:
    """{name: entry} of the manifest's `[errors]`; `x-` keys declare nothing."""
    found = manifest.get("errors")
    if not isinstance(found, dict):
        return {}
    return {name: e for name, e in found.items() if not name.startswith("x-")}


def code_entry_problems(name: str, e) -> list[str]:
    """Why one plugin API 3 `[errors.<name>]` is incomplete (spec 8.1)."""
    where = f"codes: [errors.{name}]"
    if not isinstance(e, dict):
        return [f"{where} is not a table"]
    problems = []
    for key in ("title", "message", "class", "severity"):
        if not isinstance(e.get(key), str) or not e[key].strip():
            problems.append(f"{where} needs {key}")
    for key, words, default in (
        ("class", CLASSES, None),
        ("severity", SEVERITIES, None),
        ("fixer", FIXERS, "author"),
        ("retry", RETRIES, "no"),
        ("show", SHOWS, "message"),
    ):
        value = e.get(key, default)
        if value is not None and (not isinstance(value, str) or value not in words):
            problems.append(f"{where} {key} = {value!r} is not one of {', '.join(sorted(words))}")
    problems += [f"{where} sets {key}, which only H7's own codes may" for key in H7_ONLY if key in e]
    fixer = e.get("fixer", "author")
    if fixer not in ("author", "none") and not str(e.get("next", "")).strip():
        problems.append(f"{where} needs next: what the person can do now")
    if fixer == "author" and not str(e.get("fix", "")).strip():
        problems.append(f"{where} needs fix: fixer is author")
    fields = e.get("fields", [])
    fields = set(fields) if isinstance(fields, list) else set()
    named = [h for key in ("message", "next", "fix") for h in HOLE.findall(str(e.get(key, "")))]
    once = e.get("once", [])
    named += once if isinstance(once, list) else []
    for hole in dict.fromkeys(named):
        if hole not in fields:
            problems.append(f"{where} names {{{hole}}} but fields does not list {hole}")
    return problems


def code_problems(manifest: dict, before: dict | None) -> list[str]:
    """The codes gate (L9): complete `[errors]` entries in a plugin API 3
    manifest, and a code the base declares kept, replaced or dropped with
    a breaking bump."""
    problems = []
    schema = manifest.get("schema", 1)
    if isinstance(schema, int) and schema >= 4:
        for name, e in sorted(declared_codes(manifest).items()):
            problems += code_entry_problems(name, e)
    if before is None:
        return problems
    plugin = manifest.get("name", "")
    new = declared_codes(manifest)
    taken = set()
    for e in new.values():
        replaces = e.get("replaces", []) if isinstance(e, dict) else []
        for old in replaces if isinstance(replaces, list) else []:
            if isinstance(old, str):
                taken.add(old.removeprefix(f"{plugin}/"))
    gone = sorted(set(declared_codes(before)) - set(new) - taken)
    if not gone:
        return problems
    try:
        head = semver.Version.parse(str(manifest.get("version", "")))
        base = semver.Version.parse(str(before.get("version", "")))
    except semver.SemverError:
        return problems  # the semver gate reports it
    if not at_least(head, breaking_bump(base)):
        names = ", ".join(f"{plugin}/{name}" for name in gone)
        problems.append(
            f"codes: {names} removed with no replaces naming it: {manifest.get('version')} needs at least {breaking_bump(base)}"
        )
    return problems


def changelog_problems(folder: Path, manifest: dict) -> list[str]:
    rel = core.changelog_path(manifest.get("changelog"))
    path = folder / rel
    if not path.resolve().is_relative_to(folder.resolve()):
        return [f"changelog: {rel} is outside the plugin folder"]
    version = str(manifest.get("version", ""))
    if not path.is_file():
        return [f"changelog: no {rel}"]
    if core.release_notes(path.read_bytes(), version) is None:
        return [f"changelog: {rel} has no entry for {version}"]
    return []


def codeowner_lines(root: Path) -> list[tuple[str, list[str]]]:
    path = root / CODEOWNERS
    if not path.is_file():
        return []
    lines = []
    for line in path.read_text(encoding="utf-8").splitlines():
        words = line.split("#", 1)[0].split()
        if words:
            lines.append((words[0], [w[1:] for w in words[1:] if w.startswith("@")]))
    return lines


def maintainers(root: Path) -> set[str]:
    """The owners of the `/plugins/registry.toml` line of .github/CODEOWNERS,
    lower case: whoever sets tiers and defaults approves new permissions
    too. A CODEOWNERS without that line falls back to its `/plugins/` line."""
    lines = codeowner_lines(root)
    for pattern in (f"/{PLUGINS}/registry.toml", f"/{PLUGINS}/"):
        found = {o.lower() for p, owners in lines if p == pattern for o in owners}
        if found:
            return found
    return set()


def tier(root: Path, name: str) -> str | None:
    path = root / PLUGINS / "registry.toml"
    if not path.is_file():
        return None
    entry = tomllib.loads(path.read_text(encoding="utf-8")).get("plugins", {}).get(name)
    return entry.get("tier") if isinstance(entry, dict) else None


def scope_problems(root: Path, base: Path, name: str, manifest: dict, table: dict[str, dict]) -> list[str]:
    """A scope the plugin lists that no plugin may hold, or that its tier
    may not."""
    tier = publish_tier(root, base, name)
    problems = []
    for service, declared in sorted(services(manifest).items()):
        scopes = scopes_of(table.get(service))
        for scope in declared.get("scopes", []):
            rule = scopes.get(scope)
            if not isinstance(rule, dict):
                continue
            allowed = rule.get("tiers") or []
            if rule.get("grantable") is False:
                problems.append(f"scopes: the {scope} scope of {service} is not open to plugins")
            elif allowed and tier not in allowed:
                problems.append(f"scopes: the {scope} scope of {service} is only for {' or '.join(allowed)} plugins, and {name} is {tier}")
    return problems


def codeowners_problems(root: Path, name: str) -> list[str]:
    if tier(root, name) != "community":
        return []
    if any(pattern == f"/{PLUGINS}/{name}/" and owners for pattern, owners in codeowner_lines(root)):
        return []
    return [f"codeowners: {CODEOWNERS} has no /{PLUGINS}/{name}/ line for its author"]


def reserved_names(root: Path) -> list[str]:
    """The /docs/plugins page names a plugin cannot take. Imported here,
    not at the top: the review job's sparse checkout has no devtools/docs."""
    sys.path.insert(0, str(ROOT / "devtools" / "docs"))
    from h7docs.authoring import reserved_names as names

    return names(root)


def h7_default(root: Path, name: str) -> bool:
    """Whether plugins/registry.toml marks `name` as one of H7's defaults
    (only a maintainer sets `default`)."""
    try:
        data = tomllib.loads((root / PLUGINS / "registry.toml").read_text(encoding="utf-8"))
    except (OSError, tomllib.TOMLDecodeError):
        return False
    entry = data.get("plugins", {}).get(name, {})
    return isinstance(entry, dict) and entry.get("default") is True


def starts(root: Path) -> list[str]:
    """The registry's plugins that must start on this H7, sorted: every
    entry with a folder that is not removed or marked incompatible."""
    data = tomllib.loads((root / PLUGINS / "registry.toml").read_text(encoding="utf-8"))
    found = []
    for name, entry in sorted((data.get("plugins") or {}).items()):
        if not isinstance(entry, dict) or "removed" in entry or "incompatible" in entry:
            continue
        if (root / PLUGINS / name / "plugin.toml").is_file():
            found.append(name)
    return found


def gate(name: str, root: Path, base: Path) -> Result:
    """The gates for plugins/<name>/ of `root` against `base`."""
    result = Result()
    folder = root / PLUGINS / name
    try:
        before = read_manifest(base / PLUGINS / name)
    except tomllib.TOMLDecodeError:
        before = None
    if not folder.is_dir():
        return result
    try:
        manifest = read_manifest(folder)
    except tomllib.TOMLDecodeError as e:
        result.problems.append(f"{name}: manifest: plugin.toml: {e}")
        return result
    if manifest is None:
        result.problems.append(f"{name}: manifest: no plugin.toml")
        return result
    if manifest.get("schema", 1) < 3 and (before is None or before.get("schema", 1) < 3) and h7_default(root, name):
        # One of H7's own defaults not ported yet: it follows H7's version
        # (a release bump changes every one) and staging may still add or
        # fix one in the 0.4 format. Only the review gate runs until plan M8
        # ports it; a new one is a first publish.
        result.review = additions(services(before), services(manifest)) if before is not None else ["first publish"]
        return result
    problems = []
    # A first publish only: an update to a plugin a later guide is named
    # after must not be blocked.
    if before is None and name in reserved_names(root):
        problems.append(f"name: /docs/plugins/{name} is a page of the author docs, so a plugin cannot be called {name}")
    if not any((folder / "tests").glob("*.spec.luau")):
        problems.append("tests: no tests/*.spec.luau")
    problems += readme_problems(folder, manifest)
    problems += screenshot_problems(folder, "ui" in services(manifest))
    table = grants(base)
    problems += semver_problems(manifest, before, table)
    problems += code_problems(manifest, before)
    problems += changelog_problems(folder, manifest)
    problems += codeowners_problems(root, name)
    problems += scope_problems(root, base, name, manifest, table)
    problems += token_problems(manifest, publish_tier(root, base, name), token_tiers(table))
    problems += level_problems(folder, name, methods(base))
    result.problems = [f"{name}: {p}" for p in problems]
    result.warnings = [f"{name}: warning: {w}" for w in load_warnings(manifest)]
    if before is None:
        result.review = ["first publish"]
    else:
        new_hooks = sorted(hooks(manifest) - hooks(before))
        result.review = additions(services(before), services(manifest)) + [f"new hook point {p}" for p in new_hooks]
    return result


def approved(reviews: list[dict], head: str, owners: set[str], author: str = "", comments: list[dict] = ()) -> bool:
    """A maintainer approves commit `head`: they are the author, or their
    latest review (not a comment) or `/approve <sha>` comment approves it.
    A later review of theirs (a change request) overrides an earlier
    approval."""
    if author.lower() in owners:
        return True
    events = []
    for review in reviews:
        login = str((review.get("user") or {}).get("login", "")).lower()
        if login in owners and review.get("state") != "COMMENTED":
            ok = review.get("state") == "APPROVED" and review.get("commit_id") == head
            events.append((str(review.get("submitted_at") or ""), login, ok))
    for comment in comments:
        login = str((comment.get("user") or {}).get("login", "")).lower()
        shas = APPROVE.findall(str(comment.get("body") or ""))
        if login in owners and any(head.startswith(sha) for sha in shas):
            events.append((str(comment.get("created_at") or ""), login, True))
    latest: dict[str, bool] = {}
    for _, login, ok in sorted(events, key=lambda e: e[0]):
        latest[login] = ok
    return any(latest.values())


def read_lines(path: str) -> list[str]:
    with open(path, encoding="utf-8") as f:
        return [line.strip() for line in f if line.strip()]


def summary(results: dict[str, Result]) -> str:
    lines = ["### Plugin publish gates", "", "| Plugin | Gates | Review |", "| --- | --- | --- |"]
    for name, result in results.items():
        state = "failed" if result.problems else "passed"
        lines.append(f"| {name} | {state} | {'; '.join(result.review) or 'not needed'} |")
    problems = [p for r in results.values() for p in r.problems + r.warnings]
    if problems:
        lines += ["", *[f"- {p}" for p in problems]]
    return "\n".join(lines) + "\n"


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)
    c = sub.add_parser("changed")
    c.add_argument("--files", required=True)
    c.add_argument("--outputs")
    s = sub.add_parser("starts")
    s.add_argument("--root", default=str(ROOT))
    k = sub.add_parser("check")
    k.add_argument("--root", default=str(ROOT))
    k.add_argument("--base", required=True)
    k.add_argument("--outputs")
    k.add_argument("--summary")
    k.add_argument("names", nargs="*")
    a = sub.add_parser("approved")
    a.add_argument("--root", default=str(ROOT))
    a.add_argument("--reviews", required=True)
    a.add_argument("--head", required=True)
    a.add_argument("--author", default="")
    a.add_argument("--comments")
    args = parser.parse_args(argv)

    if args.command == "changed":
        root, names = targets(read_lines(args.files))
        for name in names:
            print(name)
        if args.outputs:
            with open(args.outputs, "a", encoding="utf-8") as f:
                f.write(f"root={root}\nnames={' '.join(names)}\n")
        return 0

    root = Path(args.root)
    if args.command == "starts":
        for name in starts(root):
            print(f"{PLUGINS}/{name}")
        return 0
    if args.command == "approved":
        owners = maintainers(root)
        reviews = json.loads(Path(args.reviews).read_text(encoding="utf-8"))
        comments = json.loads(Path(args.comments).read_text(encoding="utf-8")) if args.comments else []
        if approved(reviews, args.head, owners, args.author, comments):
            print("a maintainer approved this commit")
            return 0
        who = ", ".join(f"@{o}" for o in sorted(owners)) or "a maintainer"
        print(
            f"needs-review: {who} must approve commit {args.head} (a review, or a comment"
            f" `/approve {args.head[:7]}`), then re-run this job"
        )
        return 1

    results = {name: gate(name, root, Path(args.base)) for name in args.names}
    for name, result in results.items():
        for problem in result.problems:
            print(problem)
        for warning in result.warnings:
            print(warning)
        if not result.problems:
            print(f"ok {name}")
        for reason in result.review:
            print(f"{name}: needs review: {reason}")
    review = any(r.review for r in results.values())
    if args.outputs:
        with open(args.outputs, "a", encoding="utf-8") as f:
            f.write(f"needs_review={'true' if review else 'false'}\n")
    if args.summary:
        with open(args.summary, "a", encoding="utf-8") as f:
            f.write(summary(results))
    return 1 if any(r.problems for r in results.values()) else 0


if __name__ == "__main__":
    sys.exit(main())
