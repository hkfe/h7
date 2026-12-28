"""The plugin library, h7.adam.lol/plugins: a static site built from the
registry's `index.json` (format 3, devtools/registry/build_index.py) and
the plugin folders it was built from (each README and the screenshots in
`assets/`). Standard library only (Python 3.9).

It writes:

- `index.html`: every listed plugin with its tier badge, a search box
  (site/plugins.js filters by name, description and keyword) and the
  categories;
- `category/<slug>.html`: the plugins in one category;
- `<name>.html`: one plugin: the install line, its services in plain
  words, its screenshots, its README, and its versions with their notes;
- `<name>/assets/*`: the screenshots, copied from `plugins/<name>/assets/`.

A removed plugin is not listed. All registry and README text is
HTML-escaped (the README goes through the docs' Markdown subset).
"""

import html
import re
import shutil
from pathlib import Path
from typing import Dict, List, Optional, Tuple

from . import chrome, markdown

GITHUB = "https://github.com/hkfe/h7"
FORMAT = 3
NAME = re.compile(r"^[a-z0-9][a-z0-9_-]*$")
IMAGE = re.compile(r"^assets/[A-Za-z0-9][A-Za-z0-9._-]*\.(png|gif|jpg|jpeg|webp)$")
OTHER = "other"
#: Names a plugin cannot have: the library's own pages use them.
RESERVED = {"index", "category"}
#: Link targets a README or release note may keep as they are.
SAFE = re.compile(r"^(https?://|mailto:|#)", re.IGNORECASE)


class LibraryError(Exception):
    """A malformed index, or a file it lists that the folder lacks."""

#: How each tier is shown (spec 9.2).
TIERS = {
    "official": ("◆ official", "Made by H7's maintainers, signed with H7's release key."),
    "verified": ("✓ verified", "A maintainer checked the publisher and reviewed the plugin."),
    "community": ("community", "Passed the registry's automated checks and a first review."),
}

#: What each service lets a plugin do, in plain words (spec 5.1).
SERVICES = {
    "ui": "shows its own text in H7: status items, panels, lists and popups",
    "input": "adds commands and key bindings",
    "theme": "uses H7's colours",
    "sessions": "works with your threads",
    "chat": "works with your chats",
    "settings": "has settings you can change",
    "storage": "keeps its own data between runs",
    "net": "connects to the internet",
    "exec": "runs programs on your computer",
    "fs": "reads or writes files on your computer, only where it names",
    "secrets": "keeps secrets such as tokens, hidden from logs",
    "notify": "shows desktop notifications",
    "presence": "shows your activity in other apps",
    "clipboard": "uses your clipboard",
    "plugins": "works with other plugins",
    "tasks": "runs timers and background work",
    "log": "writes to its log",
    "agents": "works with subagents and background threads",
    "approvals": "works with tool approvals",
    "history": "works with the chats stored on this computer",
    "model": "asks AI models questions with your account",
    "tools": "gives the agent new tools",
    "prompt": "adds context to your next message, as a chip you can open or remove",
    "workspace": "knows which folder you are in",
    "git": "uses git in your threads' folders",
    "backends": "sees which agent CLIs are there and what they can do",
    "windows": "works with H7's windows",
}

#: What a named scope adds, in plain words.
SCOPES = {
    ("theme", "define"): "adds its own colours",
    ("sessions", "read"): "reads them",
    ("sessions", "drive"): "sends messages to them",
    ("sessions", "swap"): "changes their coding agent, which sends the conversation to the other one",
    ("sessions", "bypass"): "may turn every approval off: the agent then runs any tool without asking",
    ("chat", "read"): "reads them",
    ("chat", "write"): "renames, pins and forks them",
    ("clipboard", "read"): "reads it, not only writes to it",
    ("plugins", "manage"): "installs, updates and removes plugins",
    ("agents", "read"): "reads them",
    ("agents", "start"): "starts threads in the background",
    ("approvals", "observe"): "sees each request",
    ("approvals", "narrow"): "may refuse a request (never approve one)",
    ("history", "usage"): "reads token and cost totals",
    ("history", "read"): "reads every stored chat, with its text",
    ("git", "read"): "reads branches and status",
    ("git", "write"): "adds and removes worktrees, deletes branches, and fetches",
    ("backends", "hooks"): "reacts to Claude Code's hook events",
    ("windows", "drive"): "switches one to another thread, or puts text in its input",
}

#: A service parameter that narrows it to a list: its plain words.
PARAMETERS = {
    "hosts": "only these hosts",
    "programs": "only these programs",
    "read": "reads only",
    "write": "writes only",
    "providers": "only",
    "tools": "these tools",
}

#: v1 permissions (schema 1 and 2 plugins), as in the docs' directory.
PERMISSIONS = {
    "model": "asks a model: runs your own claude headless, with no tools",
    "presence": "shows your activity on Discord",
    "run": "runs programs, only those it names",
    "agents": "starts Claude sessions in the background",
    "bypass": "may turn every approval off (bypassPermissions): Claude then runs any tool without asking",
}


def esc(value) -> str:
    return html.escape(str(value), quote=True)


def slug(text: str) -> str:
    return markdown.slugify(str(text))


def version_key(version: str) -> Tuple:
    """Sorts MAJOR.MINOR.PATCH[-pre] versions; a pre-release sorts below
    its release, and anything else below every version."""
    m = re.match(r"^(\d+)\.(\d+)\.(\d+)(?:-([0-9A-Za-z.-]+))?", str(version))
    if not m:
        return (-1, 0, 0, 0, ())
    major, minor, patch, pre = m.groups()
    # Semver: numeric parts compare as numbers and sort below the others.
    parts = tuple((0, int(p), "") if p.isdigit() else (1, 0, p) for p in (pre or "").split(".") if p)
    return (int(major), int(minor), int(patch), 0 if pre else 1, parts)


def listed(index: dict) -> Dict[str, dict]:
    """{name: plugin} for the plugins the site shows: not removed, with
    their latest version in `versions`. A malformed index raises
    LibraryError."""
    if not isinstance(index, dict) or index.get("format") != FORMAT:
        raise LibraryError(f"index.json: format {index.get('format') if isinstance(index, dict) else None!r}, not {FORMAT}")
    plugins = index.get("plugins")
    if not isinstance(plugins, dict):
        raise LibraryError("index.json: no plugins table")
    found = {}
    for name, plugin in sorted(plugins.items()):
        if not NAME.match(name):
            raise LibraryError(f"index.json: plugin name {name!r} is not lower-case letters, digits, - and _")
        if name in RESERVED:
            raise LibraryError(f"index.json: plugin name {name!r} is taken by the library's own pages")
        if not isinstance(plugin, dict) or "removed" in plugin:
            continue
        versions = plugin.get("versions")
        if not isinstance(versions, dict) or not isinstance(versions.get(plugin.get("latest")), dict):
            raise LibraryError(f"index.json: {name} has no entry for its latest version")
        found[name] = plugin
    return found


def latest(plugin: dict) -> dict:
    return plugin["versions"][plugin["latest"]]


def categories(version: dict) -> List[str]:
    found = [c for c in version.get("categories") or [] if isinstance(c, str) and c.strip()]
    return found or [OTHER]


def tier(plugin: dict) -> str:
    return plugin.get("tier") if plugin.get("tier") in TIERS else "community"


def badge(plugin: dict) -> str:
    t = tier(plugin)
    out = f'<span class="badge {esc(t)}" title="{esc(TIERS[t][1])}">{esc(TIERS[t][0])}</span>'
    if plugin.get("default"):
        out += ' <span class="tag">default</span>'
    return out


def _words(items) -> str:
    return ", ".join(f"<code>{esc(i)}</code>" for i in items)


def service_lines(version: dict) -> List[str]:
    """Each service the plugin declares, in plain words, as HTML; for a v1
    plugin, its permissions."""
    services = version.get("services")
    lines = []
    if isinstance(services, dict) and services:
        for name in sorted(services):
            spec = services[name]
            spec = spec if isinstance(spec, dict) else {}
            what = SERVICES.get(name, f"uses the {name} service")
            line = f"<strong>{esc(name)}</strong>: {esc(what)}"
            extra = []
            for scope in spec.get("scopes") or []:
                extra.append(esc(SCOPES.get((name, scope), f"scope {scope}")))
            for key, words in PARAMETERS.items():
                value = spec.get(key)
                if isinstance(value, list) and value:
                    extra.append(f"{esc(words)}: {_words(value)}")
            if extra:
                line += "; " + "; ".join(extra)
            why = spec.get("why")
            if isinstance(why, str) and why.strip():
                line += f" <span class=\"why\">({esc(why.strip())})</span>"
            lines.append(line)
        return lines
    permissions = version.get("permissions")
    if isinstance(permissions, dict):
        for name in sorted(permissions):
            value = permissions[name]
            if value is False:
                continue
            line = f"<strong>{esc(name)}</strong>: {esc(PERMISSIONS.get(name, name))}"
            programs = value.get("programs") if isinstance(value, dict) else None
            if programs:
                line += f": {_words(programs)}"
            lines.append(line)
    return lines


def screenshots(version: dict) -> List[str]:
    return [f for f in version.get("files") or [] if isinstance(f, str) and IMAGE.match(f)]


def link_fixer(name: str, shots: List[str]):
    """Rewrites a link in a plugin's README or release notes: http(s),
    mailto and #anchors stay; a screenshot in `shots` goes to the copied
    asset; a
    /-rooted link goes to the repository on GitHub; anything else (a file
    in the folder, or another scheme such as javascript:) goes to the
    plugin's folder on GitHub."""

    def fix(url: str) -> str:
        safe = SAFE.match(url)
        if safe:
            # The site's link check knows only lower-case schemes.
            return url[: safe.end()].lower() + url[safe.end() :]
        if url.startswith("/") and not url.startswith("//"):
            return f"{GITHUB}/blob/staging{url}"
        path = url[2:] if url.startswith("./") else url
        if path.split("#")[0] in shots:
            return f"/plugins/{name}/{path}"
        return f"{GITHUB}/blob/staging/plugins/{name}/{path.lstrip('/')}"

    return fix


def scope_ids(body: str, prefix: str) -> str:
    """Prefixes the heading ids in rendered Markdown, and the #anchor links
    to them, so they cannot clash with the page's own ids or another
    block's. An #anchor to anything else (the page's #versions) stays.
    Slugs never hold `--`, so a prefix ending in it is unique."""
    ids = set(re.findall(r'\bid="([^"]+)"', body))
    body = re.sub(r'\bid="([^"]+)"', lambda m: f'id="{prefix}{m.group(1)}"', body)
    # Heading ids are lower case; a hand-written #Install still means it.
    return re.sub(
        r'href="#([^"]+)"',
        lambda m: f'href="#{prefix}{m.group(1).lower()}"' if m.group(1).lower() in ids else m.group(0),
        body,
    )


def unimage(text: str) -> str:
    """Turns ![alt](url) into [alt](url), outside fenced code blocks and
    `code` spans."""
    out = []
    fenced = False
    for line in text.split("\n"):
        # As markdown.render: only a bare ``` closes a fence.
        if line.strip() == "```" if fenced else markdown._FENCE.match(line.strip()):
            fenced = not fenced
        elif not fenced:
            parts = re.split(r"(`[^`]*`)", line)
            for i in range(0, len(parts), 2):
                parts[i] = re.sub(r"!\[([^\]]*)\]\(", lambda m: f"[{m.group(1) or 'image'}](", parts[i])
            line = "".join(parts)
        out.append(line)
    return "\n".join(out)


def readme_html(name: str, text: str, shots: List[str]) -> str:
    """The README in the docs' Markdown subset. An image becomes a link to
    the screenshot (they are shown above it); links go through
    link_fixer."""
    body, _ = markdown.render(unimage(text), link_fixer(name, shots))
    body = scope_ids(body, "readme--")
    # The page has its own h1; the README's headings start at h2.
    return re.sub(r"<(/?)h1([ >])", r"<\1h2\2", body)


def install_html(name: str, plugin: dict) -> str:
    if plugin.get("default"):
        return (
            "<p>Installed with H7. To bring it back after removing it:</p>"
            f'<pre class="shell"><code>h7 plugin reset-defaults {esc(name)}</code></pre>'
        )
    return (
        f'<pre class="shell"><code>h7 plugin install {esc(name)}</code></pre>'
        "<p>Or press <code>i</code> on it in the Browse tab of <code>/plugins</code>. "
        "In the nightly builds; not in 0.5.0.</p>"
    )


def versions_html(name: str, plugin: dict, shots: List[str]) -> str:
    yanked = plugin.get("yanked") if isinstance(plugin.get("yanked"), dict) else {}
    rows = []
    used: set = set()
    for version in sorted(plugin["versions"], key=version_key, reverse=True):
        # 1.0.0-rc.1 and 1.0.0-rc-1 share a slug; a repeat gets a suffix.
        # Slugs never hold `--`, so neither does an id or its notes prefix.
        vid, n = f"v{slug(version)}", 1
        while vid in used:
            n += 1
            vid = f"v{slug(version)}-{n}"
        used.add(vid)
        entry = plugin["versions"][version]
        entry = entry if isinstance(entry, dict) else {}
        mark = ""
        if version in yanked:
            mark = f' <span class="tag yanked" title="{esc(yanked[version])}">yanked</span>'
        rows.append(f'<h3 id="{esc(vid)}"><code>{esc(version)}</code>{mark}</h3>')
        if version in yanked:
            rows.append(f"<p>Yanked: {esc(yanked[version])}</p>")
        notes = entry.get("notes")
        if isinstance(notes, str) and notes.strip():
            body, _ = markdown.render(notes, link_fixer(name, shots))
            body = scope_ids(body, f"{vid}--")
            rows.append(re.sub(r"<(/?)h[1-4]([ >])", r"<\1h4\2", body))
        else:
            rows.append("<p>No notes.</p>")
    return "\n".join(rows)


def facts_html(name: str, plugin: dict, names: set) -> str:
    version = latest(plugin)
    h7 = version.get("h7") if isinstance(version.get("h7"), dict) else {}
    deps = version.get("dependencies") if isinstance(version.get("dependencies"), dict) else {}
    rows = [
        ["version", f"<code>{esc(plugin['latest'])}</code>"],
        ["by", esc(", ".join(a for a in version.get("authors") or [] if isinstance(a, str)) or "?")],
        ["needs H7", f"<code>{esc(h7['min'])}</code> or newer" if h7.get("min") else "any"],
        ["license", esc(version.get("license") or "?")],
        [
            "categories",
            ", ".join(f'<a href="/plugins/category/{esc(slug(c))}">{esc(c)}</a>' for c in categories(version)),
        ],
    ]
    if deps:
        rows.append(
            [
                "requires",
                ", ".join(
                    f'<a href="/plugins/{esc(d)}">{esc(d)}</a>' if d in names else esc(d) for d in sorted(deps)
                ),
            ]
        )
    repo = version.get("repository")
    if isinstance(repo, str) and repo.startswith("https://"):
        rows.append(["source", f'<a href="{esc(repo)}">{esc(repo)}</a>'])
    body = "".join(f"<tr><th>{k}</th><td>{v}</td></tr>" for k, v in rows)
    return f'<div class="table"><table class="facts"><tbody>{body}</tbody></table></div>'


def plugin_page(name: str, plugin: dict, readme: Optional[str], names: set) -> str:
    version = latest(plugin)
    parts = [
        f'<header class="doc-head"><h1>{esc(name)}</h1>',
        f'<p class="lede">{esc(version.get("description", ""))}</p>',
        f"<p>{badge(plugin)}</p></header>",
        '<div class="prose">',
        facts_html(name, plugin, names),
        '<h2 id="install">Install</h2>',
        install_html(name, plugin),
        '<h2 id="services">What it can do</h2>',
    ]
    lines = service_lines(version)
    if lines:
        parts.append("<p>The services it uses, and what each lets it do:</p><ul class=\"services\">")
        parts += [f"<li>{line}</li>" for line in lines]
        parts.append("</ul>")
    else:
        parts.append("<p>Nothing beyond showing its own text: it asks for no services.</p>")
    shots = screenshots(version)
    if shots:
        parts.append('<h2 id="screenshots">Screenshots</h2><div class="shots">')
        for shot in shots:
            src = f"/plugins/{esc(name)}/{esc(shot)}"
            parts.append(f'<a href="{src}"><img src="{src}" alt="{esc(name)}: {esc(shot[7:])}" loading="lazy"></a>')
        parts.append("</div>")
    if readme is not None:
        parts.append('<h2 id="readme">README</h2>')
        parts.append(readme_html(name, readme, shots))
    parts.append('<h2 id="versions">Versions</h2>')
    parts.append(versions_html(name, plugin, shots))
    parts.append("</div>")
    return "\n".join(parts)


def card(name: str, plugin: dict) -> str:
    version = latest(plugin)
    words = " ".join([name, str(version.get("description", ""))] + [str(k) for k in version.get("keywords") or []])
    return (
        f'<li data-search="{esc(words.lower())}"><div><a href="/plugins/{esc(name)}">{esc(name)}</a> {badge(plugin)}</div>'
        f'<span>{esc(version.get("description", ""))}</span></li>'
    )


def by_category(plugins: Dict[str, dict]) -> Dict[str, List[str]]:
    """{category: plugin names}. Categories with the same slug (`C++` and
    `c`) share one page, shown under the first name in sorted order."""
    shown: Dict[str, str] = {}
    found: Dict[str, set] = {}
    for name, plugin in plugins.items():
        for c in categories(latest(plugin)):
            key = slug(c)
            shown[key] = min(shown.get(key, c), c)
            found.setdefault(key, set()).add(name)
    keys = sorted(found, key=lambda k: (k == OTHER, shown[k]))
    return {shown[k]: sorted(found[k]) for k in keys}


def order(plugins: Dict[str, dict]) -> List[str]:
    """Official first, then verified, then community; by name within."""
    rank = {"official": 0, "verified": 1, "community": 2}
    return sorted(plugins, key=lambda n: (rank[tier(plugins[n])], n))


def category_nav(cats: Dict[str, List[str]], current: Optional[str] = None) -> str:
    links = ['<nav class="cats" aria-label="Categories"><a href="/plugins">all</a>']
    for c, names in cats.items():
        attr = ' aria-current="page"' if c == current else ""
        links.append(f'<a href="/plugins/category/{esc(slug(c))}"{attr}>{esc(c)} <span>{len(names)}</span></a>')
    links.append("</nav>")
    return " ".join(links)


def index_page(plugins: Dict[str, dict]) -> str:
    cats = by_category(plugins)
    return "\n".join(
        [
            '<header class="doc-head"><h1>Plugins</h1>',
            '<p class="lede">Every plugin in H7\'s registry. Install one with '
            "<code>h7 plugin install &lt;name&gt;</code>, and see yours with <code>/plugins</code> in H7.</p></header>",
            '<div class="search" id="find" hidden><label class="label" for="q">Search the plugins</label>'
            '<input type="search" id="q" autocomplete="off" spellcheck="false" placeholder="Search" '
            'aria-controls="plugins"></div>',
            category_nav(cats),
            '<ul class="pages" id="plugins">' + "".join(card(n, plugins[n]) for n in order(plugins)) + "</ul>",
            '<p id="none" hidden>No plugin matches.</p>',
        ]
    )


def category_page(cat: str, names: List[str], plugins: Dict[str, dict], cats: Dict[str, List[str]]) -> str:
    chosen = {n: plugins[n] for n in names}
    return "\n".join(
        [
            f'<header class="doc-head"><h1>{esc(cat)}</h1></header>',
            category_nav(cats, cat),
            '<ul class="pages">' + "".join(card(n, plugins[n]) for n in order(chosen)) + "</ul>",
        ]
    )


def document(title: str, crumbs: List[Tuple[str, Optional[str]]], body: str, description: str, script: bool = False) -> str:
    """A library page in the site's header and footer (chrome.py). `crumbs`
    are the pages above it; `script`: it has the search box (plugins.js).
    docs.js adds the Copy buttons."""
    trail = " · ".join(f'<a href="{esc(url)}">{esc(text)}</a>' if url else esc(text) for text, url in crumbs)
    js = f'<script src="{chrome.asset("/plugins.js")}" defer></script>\n' if script else ""
    note = " Plugins are published as pull requests; each one passes the registry's checks first."
    return f"""<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{esc(title)}</title>
<meta name="description" content="{esc(description)}">
<meta name="color-scheme" content="dark">
<meta name="theme-color" content="#ff8f40">
<link rel="icon" href="/favicon.svg" type="image/svg+xml">
<link rel="apple-touch-icon" href="/img/apple-touch-icon.png">
<link rel="stylesheet" href="{chrome.asset('/style.css')}">
<link rel="stylesheet" href="{chrome.asset('/docs.css')}">
<script src="{chrome.asset('/docs.js')}" defer></script>
{js}</head>
<body class="docs library">
{chrome.header()}
<main id="content" class="wrap docs-main">
<article class="doc">
<p class="label">{trail}</p>
{body}
</article>
</main>
{chrome.footer(note)}
</body>
</html>
"""


def _write(path: Path, text: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with open(path, "w", encoding="utf-8", newline="\n") as f:
        f.write(text)


def write_site(out: Path, index: dict, root: Path) -> List[Path]:
    """Writes the library under `out` (emptied first) from `index` and the
    folders in `root/plugins/`, and returns the files written."""
    plugins = listed(index)
    names = set(plugins)
    if out.exists():
        shutil.rmtree(out)
    written = []
    home = out / "index.html"
    _write(home, document("H7 plugins", [("Plugin library", None)], index_page(plugins), "Every plugin in H7's registry.", True))
    written.append(home)
    cats = by_category(plugins)
    for cat, members in cats.items():
        path = out / "category" / f"{slug(cat)}.html"
        _write(
            path,
            document(
                f"{cat} · H7 plugins",
                [("Plugin library", "/plugins"), ("Category", None)],
                category_page(cat, members, plugins, cats),
                f"H7 plugins in {cat}.",
            ),
        )
        written.append(path)
    for name, plugin in plugins.items():
        folder = root / "plugins" / name
        readme_path = folder / "README.md"
        readme = readme_path.read_text(encoding="utf-8") if readme_path.is_file() else None
        for shot in screenshots(latest(plugin)):
            source = folder / shot
            if not source.is_file():
                raise LibraryError(f"plugins/{name}/{shot}: listed in index.json but missing")
            target = out / name / shot
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(source, target)
            written.append(target)
        page = out / f"{name}.html"
        _write(
            page,
            document(
                f"{name} · H7 plugins",
                [("Plugin library", "/plugins")],
                plugin_page(name, plugin, readme, names),
                str(latest(plugin).get("description", "")),
            ),
        )
        written.append(page)
    return written
