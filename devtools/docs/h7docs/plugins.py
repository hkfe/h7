"""The plugin directory, h7.adam.lol/docs/plugins/directory: a short list of
the plugins in `plugins/` (H7 0.5's library), each linking to its page in
the library at h7.adam.lol/plugins (devtools/docs/library.py, built from
`plugins/marketplace.json`), which shows its services, versions and screenshots.

The docs keep no page per plugin: the 0.4 directory built them from the
v1 index (`plugin-registry/index.json`, deleted in 0.6.1), which listed plugins
that 0.5 removed, with 0.4 versions and permissions. The library is linked
by its full URL, because the site build leaves it out on a machine without
Python 3.11 (devtools/scripts/site-build.sh) and the link check would then fail.

Standard library only (Python 3.9: no tomllib). Only two things are read:
each `plugins/<name>/plugin.toml`'s top-level `description`, and which
plugins `plugins/registry.toml` marks `default = true`. All of it is
HTML-escaped.
"""

import html
import re
from pathlib import Path
from typing import Dict, List

from .library import built_for
from .markdown import smarten, table
from .model import Page, Section

LIBRARY = "https://h7.adam.lol/plugins"


def esc(value) -> str:
    return html.escape(str(value), quote=True)


def prose(value) -> str:
    """A manifest's text in a sentence: escaped, with curly quotes."""
    return esc(smarten(str(value)))


def _string(value: str) -> str:
    m = re.match(r'"((?:[^"\\]|\\.)*)"', value)
    return m.group(1) if m else ""


def read_manifest(path: Path) -> Dict[str, object]:
    """The top-level `key = "text"`, `key = ["a", "b"]` and `key = true`
    lines of a plugin.toml (those before its first table)."""
    found: Dict[str, object] = {}
    if not path.is_file():
        return found
    for line in path.read_text(encoding="utf-8").splitlines():
        line = line.strip()
        if line.startswith("["):
            break
        m = re.match(r"^([A-Za-z_][\w-]*)\s*=\s*(.+?)\s*(?:#.*)?$", line)
        if not m:
            continue
        key, value = m.group(1), m.group(2)
        if value.startswith("["):
            found[key] = re.findall(r'"((?:[^"\\]|\\.)*)"', value)
        elif value.startswith('"'):
            found[key] = _string(value)
        elif value in ("true", "false"):
            found[key] = value == "true"
    return found


def defaults(registry: Path) -> List[str]:
    """The plugins `registry.toml` marks `default = true`: H7 ships them."""
    return sorted(name for name, value in entries(registry, "default").items() if value == "true")


def h7_ranges(registry: Path) -> Dict[str, str]:
    """{name: range} for the plugins `registry.toml` gives an `h7` range:
    `"<0.6.0"` is a plugin for H7 0.5."""
    return {name: _string(value) for name, value in entries(registry, "h7").items() if _string(value)}


def entries(registry: Path, key: str) -> Dict[str, str]:
    """{name: the value as written} for each `[plugins.<name>]` that sets `key`."""
    out: Dict[str, str] = {}
    name = ""
    if not registry.is_file():
        return out
    for line in registry.read_text(encoding="utf-8").splitlines():
        line = line.split("#", 1)[0].strip()
        table_name = re.match(r"^\[plugins\.([a-z0-9-]+)\]$", line)
        if table_name:
            name = table_name.group(1)
        elif line.startswith("["):
            name = ""
        else:
            m = re.match(rf"^{key}\s*=\s*(.+)$", line)
            if name and m:
                out[name] = m.group(1).strip()
    return out


def plugin_names(root: Path) -> List[str]:
    """Every plugin folder in `plugins/`: one with a plugin.toml."""
    folders = root / "plugins"
    if not folders.is_dir():
        return []
    return sorted(p.name for p in folders.iterdir() if (p / "plugin.toml").is_file())


def load_plugins(root: Path) -> Section:
    names = plugin_names(root)
    shipped = set(defaults(root / "plugins" / "registry.toml"))
    old = h7_ranges(root / "plugins" / "registry.toml")
    rows = []
    for name in sorted(names, key=lambda n: (n not in shipped, n in old, n)):
        manifest = read_manifest(root / "plugins" / name / "plugin.toml")
        mark = ' <span class="tag">default</span>' if name in shipped else ""
        if name in old:
            mark += f' <span class="tag">for {esc(built_for(old[name]))}</span>'
        rows.append(
            [f'<a href="{LIBRARY}/{esc(name)}">{esc(name)}</a>{mark}', prose(manifest.get("description", ""))]
        )
    th = "".join(f"<th>{esc(h)}</th>" for h in ["plugin", "what it does"])
    body = "".join("<tr>" + "".join(f"<td>{c}</td>" for c in row) + "</tr>" for row in rows)
    page = Page(
        section="plugins",
        slug="directory",
        title="Plugin directory",
        order=0,
        body=(
            f'<p>Every plugin is in the library at <a href="{LIBRARY}">h7.adam.lol/plugins</a>, with its services, '
            "versions and screenshots, and inside H7 in <code>/plugins</code>, under Browse. Install one there, or with "
            "<code>h7 plugin install &lt;name&gt;</code>. The ones marked default ship inside H7. "
            + ("The ones marked for an older H7 were built on its services and do not start on newer ones. " if old else "")
            + 'See <a href="/docs/guide/plugins">Plugins</a> for how they work.</p>'
            + table("Plugins", th, body)
        ),
        description="The plugins in H7's library, and where to find them.",
        html=True,
    )
    return Section("directory", "Plugin directory", [page])
