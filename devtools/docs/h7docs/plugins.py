"""The plugin directory, h7.adam.lol/docs/plugins/directory: one page per
registry plugin (at h7.adam.lol/docs/plugins/<name>, beside the author docs;
the publish gates and this refuse a name in
authoring.reserved_names),
from the v1 index (`plugin-registry/index.json`, frozen for 0.4 clients) and
each plugin's `plugins/<name>/plugin.toml` alone. The frozen index does
not follow the ports, so its hashes are not shown; its versions and file
lists go stale too. h7.adam.lol/plugins (devtools/docs/library.py, from
`plugins/index.json`) is the full library; this directory stays while
the site build may run without Python 3.11 and so without the library.
Standard library only (Python 3.9: no tomllib, so plugin.toml is read with
a small reader for its top-level `key = "text"` and `key = ["a", "b"]`
lines and its `[permissions]` table; nothing else in it is needed here).

index.json format 1: `plugins` is an object keyed by name; a missing
`default` means false. When a newer manifest also puts `settings`,
`permissions`, `errors` or `commands` in an entry, they are shown too.
All registry text is HTML-escaped.
"""

import html
import json
import re
from pathlib import Path
from typing import Dict, List

from .authoring import reserved_names
from .markdown import smarten, table, wrapped_pre
from .model import DocsError, Page, Section

GITHUB = "https://github.com/hkfe/h7"

#: What each permission lets a plugin do (README, "Permissions").
PERMISSIONS = {
    "model": "asks a model: runs your own claude headless, with no tools",
    "presence": "shows your activity on Discord",
    "run": "runs programs, only those it names",
    "agents": "starts Claude sessions in the background",
    "bypass": "may turn every approval off (bypassPermissions): Claude then runs any tool without asking",
    "history": "reads and searches the Claude chats on this computer",
    "notify": "shows OS notifications",
    "manage": "lists, checks and turns other plugins on and off; never asked for in the app (H7's own plugins have it)",
}


def esc(value) -> str:
    return html.escape(str(value), quote=True)


def prose(value) -> str:
    """A manifest's text (a description, a reason) in a sentence: escaped,
    with curly quotes."""
    return esc(smarten(str(value)))


def _strings(value: str) -> List[str]:
    return re.findall(r'"((?:[^"\\]|\\.)*)"', value)


def read_manifest(path: Path) -> Dict[str, object]:
    """The top-level string and string-array keys of a plugin.toml, and its
    `[permissions]` table (schema 2): `permissions` lists the names,
    `reasons` maps a name to the plugin's own reason, `run` the programs."""
    found: Dict[str, object] = {}
    if not path.is_file():
        return found
    table = ""
    for line in path.read_text(encoding="utf-8").splitlines():
        line = line.strip()
        if line.startswith("["):
            table = line.strip("[]").strip()
            continue
        m = re.match(r'^([A-Za-z_][\w-]*)\s*=\s*(.+?)\s*(?:#.*)?$', line)
        if not m:
            continue
        key, value = m.group(1), m.group(2)
        if table == "permissions":
            # `name = "reason"`, `name = true`, or `run = { programs = [...], why = "..." }`
            found.setdefault("permissions", [])
            reasons = found.setdefault("reasons", {})
            if value == "false":
                continue
            found["permissions"].append(key)
            if value.startswith('"'):
                reasons[key] = _strings(value)[0] if _strings(value) else ""
            elif value.startswith("{"):
                why = re.search(r'\bwhy\s*=\s*"((?:[^"\\]|\\.)*)"', value)
                if why:
                    reasons[key] = why.group(1)
                listed = re.search(r'\b(?:programs|hosts)\s*=\s*\[([^\]]*)\]', value)
                if key == "run" and listed:
                    found["run"] = _strings(listed.group(1))
            continue
        if table:
            continue
        if value.startswith("["):
            found[key] = _strings(value)
        elif value.startswith('"'):
            s = re.match(r'"((?:[^"\\]|\\.)*)"', value)
            if s:
                found[key] = s.group(1)
        elif value in ("true", "false"):
            found[key] = value == "true"
    return found


def _from_v2(index: dict) -> Dict[str, dict]:
    """Each plugin of an `index.v2.json` as an `index.json` entry: its
    latest version (a yanked one is left out)."""
    out = {}
    for name, plugin in (index.get("plugins") or {}).items():
        if not isinstance(plugin, dict):
            continue
        latest = plugin.get("latest")
        version = (plugin.get("versions") or {}).get(latest) if isinstance(latest, str) else None
        if not isinstance(version, dict) or version.get("yanked"):
            continue
        h7 = version.get("h7") or {}
        entry = {
            "version": latest,
            "description": plugin.get("description", ""),
            "author": ", ".join(plugin.get("authors") or []),
            "requires": sorted((version.get("dependencies") or {}).keys()),
            "default": bool(plugin.get("default")),
        }
        if isinstance(h7, dict) and h7.get("min"):
            entry["min_h7"] = h7["min"]
        out[name] = entry
    return out


def load_index(registry: Path) -> Dict[str, dict]:
    """{name: entry}, from format 1 (an object keyed by name) or a list of
    entries that carry their `name`. With an `index.v2.json` next to it,
    its plugins too: schema-2 plugins are only there."""
    data = json.loads((registry / "index.json").read_text(encoding="utf-8"))
    plugins = data.get("plugins") or {}
    if isinstance(plugins, list):
        plugins = {p["name"]: p for p in plugins if isinstance(p, dict) and p.get("name")}
    v2_path = registry / "index.v2.json"
    if v2_path.is_file():
        for name, entry in _from_v2(json.loads(v2_path.read_text(encoding="utf-8"))).items():
            plugins.setdefault(name, entry)
    out = {}
    for name, entry in plugins.items():
        entry = dict(entry)
        entry.setdefault("default", False)
        out[name] = entry
    return out


def _list(items: List[str], render=esc) -> str:
    return "<ul>" + "".join(f"<li>{render(i)}</li>" for i in items) + "</ul>"


def _table(name: str, head: List[str], rows: List[List[str]]) -> str:
    """A table named `name` (markdown.table): the heading it is under."""
    th = "".join(f"<th>{esc(h)}</th>" for h in head)
    body = "".join("<tr>" + "".join(f"<td>{c}</td>" for c in row) + "</tr>" for row in rows)
    return table(name, th, body)


def permission_note(permissions: List[str], default: bool) -> str:
    """When H7 asks for these, as server/h7-server/src/plugins.rs
    (`Grants::allowed`) decides: H7's unedited default plugins have their
    permissions without asking, except `history`; `index` is never asked
    for by a plugin in the H7 home; `manage` is never asked for in the app."""
    code = lambda p: f"<code>{p}</code>"  # noqa: E731
    asked = [p for p in permissions if p not in ("index", "manage")]
    notes = []
    if default:
        trusted = [p for p in asked if p != "history"]
        if trusted:
            notes.append(
                "H7's own copy of this plugin, as it ships, has these without asking. "
                "If you edit it, or install a different plugin with the same name, "
                "H7 asks you once before that copy may use each one."
            )
        if "history" in asked:
            notes.append(f"H7 asks you once before even its own copy may use {code('history')}.")
    elif asked:
        notes.append("H7 asks you once before the plugin may use each of these.")
    if "index" in permissions:
        notes.append(f"{code('index')} is never asked for: it reaches only the plugin's own database, and every plugin in your H7 home has it.")
    if "manage" in permissions:
        if default:
            notes.append(
                f"{code('manage')} is never asked for in the app: H7's own copy has it, "
                "and an edited copy only once you allow it from a shell."
            )
        else:
            notes.append(f"{code('manage')} is never asked for in the app: allow it from a shell.")
    return " ".join(notes)


def plugin_body(name: str, entry: dict, manifest: Dict[str, object], names: set) -> str:
    parts = []
    facts = [
        ["version", f"<code>{esc(entry.get('version', '?'))}</code>"],
        ["author", esc(entry.get("author", "?"))],
        ["needs H7", f"<code>{esc(entry.get('min_h7', 'any'))}</code> or newer" if entry.get("min_h7") else "any"],
        ["default", "yes: ships inside H7" if entry.get("default") else "no"],
    ]
    parts.append(_table("Plugin facts", [], facts))
    parts.append('<h2 id="install">Install</h2>')
    if entry.get("default"):
        parts.append("<p>Installed with H7. To bring it back after removing it:</p>" + wrapped_pre([f"h7 plugin reset-defaults {name}"]))
    else:
        parts.append(wrapped_pre([f"h7 plugin install {name}"]) + f"<p>Or <code>/plugin install {esc(name)}</code> inside H7.</p>")
    requires = entry.get("requires") or []
    if requires:
        parts.append('<h2 id="requires">Requires</h2>')
        parts.append(
            _list(requires, lambda r: f'<a href="/docs/plugins/{esc(r)}">{esc(r)}</a>' if r in names else esc(r))
        )
    permissions = entry.get("permissions") or manifest.get("permissions") or []
    if permissions:
        parts.append(f'<h2 id="permissions">Permissions</h2><p>{permission_note(permissions, entry.get("default"))}</p>')
        reasons = manifest.get("reasons") or {}
        rows = [
            [f"<code>{esc(p)}</code>", prose(PERMISSIONS.get(p, "")), prose(reasons.get(p, ""))] for p in permissions
        ]
        if any(r[2] for r in rows):
            parts.append(_table("Permissions", ["permission", "what it allows", "the plugin's reason"], rows))
        else:
            parts.append(_table("Permissions", ["permission", "what it allows"], [r[:2] for r in rows]))
        run = manifest.get("run") or []
        if run:
            parts.append("<p>Programs it may run: " + ", ".join(f"<code>{esc(r)}</code>" for r in run) + ".</p>")
    for key, title in (("commands", "Commands"), ("settings", "Settings"), ("errors", "Errors")):
        value = entry.get(key)
        if not value:
            continue
        parts.append(f'<h2 id="{key}">{title}</h2>')
        if isinstance(value, dict):
            rows = []
            for k, v in value.items():
                desc = v.get("description", "") if isinstance(v, dict) else v
                rows.append([f"<code>{esc(k)}</code>", prose(desc)])
            parts.append(_table(title, ["name", "description"], rows))
        elif isinstance(value, list):
            parts.append(_list([v if isinstance(v, str) else json.dumps(v) for v in value]))
    files = entry.get("files") or []
    if files:
        parts.append('<h2 id="files">Files</h2>')
        parts.append(
            _list(files, lambda f: f'<a href="{GITHUB}/blob/staging/plugins/{esc(name)}/{esc(f)}"><code>{esc(f)}</code></a>')
        )
    return "\n".join(parts)


def load_plugins(root: Path) -> Section:
    index = load_index(root / "plugin-registry")
    folders = root / "plugins"
    names = set(index)
    clash = sorted(names & set(reserved_names(root)))
    if clash:
        name = clash[0]
        raise DocsError(
            root / "plugin-registry" / "index.json",
            1,
            f"the plugin {name} would be at /docs/plugins/{name}, which is a page of the author docs: rename it",
        )
    pages = [
        Page(
            section="plugins",
            slug="directory",
            title="Plugin directory",
            order=0,
            body="",
            description="Every plugin in the registry. H7's own are marked default.",
            html=True,
        )
    ]
    rows = []
    for name in sorted(index, key=lambda n: (not index[n]["default"], n)):
        entry = index[name]
        manifest = read_manifest(folders / name / "plugin.toml")
        pages.append(
            Page(
                section="plugins",
                slug=name,
                title=name,
                order=1 if entry["default"] else 2,
                body=plugin_body(name, entry, manifest, names),
                description=str(entry.get("description", "")),
                html=True,
                edit=f"plugins/{name}/plugin.toml" if (folders / name / "plugin.toml").is_file() else "",
            )
        )
        mark = ' <span class="tag">default</span>' if entry["default"] else ""
        rows.append(
            [f'<a href="/docs/plugins/{esc(name)}">{esc(name)}</a>{mark}', prose(entry.get("description", "")), f"<code>{esc(entry.get('version', ''))}</code>"]
        )
    pages[0].body = (
        "<p>Install one with <code>h7 plugin install &lt;name&gt;</code>, or <code>/plugin install &lt;name&gt;</code> inside H7. "
        'See <a href="/docs/guide/plugins">Plugins</a> for how they work.</p>'
        + _table("Plugins", ["plugin", "what it does", "version"], rows)
    )
    return Section("directory", "Plugin directory", pages)
