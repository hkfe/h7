"""The plugin library, h7.adam.lol/plugins: a static site built from the
registry's `marketplace.json` (format 3, devtools/registry/build_index.py) and
the plugin folders it was built from (each README and the screenshots in
`assets/`). Standard library only (Python 3.9).

It writes:

- `index.html`: every listed plugin with its tier badge, a search box
  (site/plugins.js filters by name, description and keyword) and the
  categories;
- `category/<slug>.html`: the plugins in one category;
- `<name>.html`: one plugin: the install line, its services in plain
  words, its screenshots, its README, and its versions with their notes;
- `<name>/health.html`: its health tab, the author dashboard. site/plugins.js
  fills it from /api/plugin-reports/<name> (site/api/README.md);
- `<name>/assets/*`: the screenshots, copied from `plugins/<name>/assets/`.

A removed plugin is not listed. One whose registry entry sets `h7` (such
as `"<0.6.0"`, a plugin built on H7 0.5's services) is marked "for H7 0.5".
All registry and README text is HTML-escaped (the README goes through the
docs' Markdown subset).
"""

import html
import re
import shutil
from pathlib import Path
from typing import Dict, List, Optional, Tuple

from . import markdown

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
    "official": ("Official", "Made by H7's maintainers, signed with H7's release key."),
    "verified": ("Verified", "A maintainer checked the publisher and reviewed the plugin."),
    "community": ("Community", "Passed the registry's automated checks and a first review."),
}

#: What each service lets a plugin do, in plain words (spec 5.1).
SERVICES = {
    "ui": "shows its own text in H7: status items, panels, lists and popups",
    "input": "adds commands and key bindings",
    "theme": "uses H7's colours",
    "sessions": "sees your Claude sessions",
    "chat": "reads your chats",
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
    "agents": "sees your background agents",
    "approvals": "watches approval requests",
    "history": "reads your usage history",
    "model": "asks a model (your own Claude, with no tools)",
    "tools": "gives Claude new tools",
    "prompt": "adds context to what you send Claude",
    "workspace": "knows which folder you are in",
    "git": "reads the folder's git state",
    "backends": "reacts to Claude's hook events",
    "windows": "works with H7's windows",
}

#: What a named scope adds, in plain words.
SCOPES = {
    ("theme", "define"): "adds its own colours",
    ("sessions", "read"): "reads them",
    ("sessions", "drive"): "sends messages to them",
    ("sessions", "bypass"): "may turn every approval off: Claude then runs any tool without asking",
    ("chat", "read"): "reads them",
    ("chat", "write"): "renames and pins them",
    ("clipboard", "read"): "reads it, not only writes to it",
    ("plugins", "manage"): "installs, updates and removes plugins",
    ("agents", "read"): "reads them",
    ("agents", "start"): "starts Claude sessions in the background",
    ("approvals", "observe"): "sees each request",
    ("approvals", "narrow"): "may refuse a request (never approve one)",
    ("history", "usage"): "reads token and cost totals",
    ("history", "read"): "reads past transcripts",
    ("git", "read"): "reads branches and status",
    ("git", "write"): "changes branches and worktrees",
    ("backends", "hooks"): "reacts to them",
    ("windows", "drive"): "opens and moves them",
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


def built_for(h7: str) -> str:
    """The H7 a registry `h7` range is for: "H7 0.5" for `<0.6.0`, else
    "H7 <range>" (packaging/h7pkg/core.py built_for)."""
    req = h7.strip()
    m = re.fullmatch(r"<\s*(\d+)\.(\d+)\.0", req)
    if m and int(m.group(2)) > 0:
        return f"H7 {m.group(1)}.{int(m.group(2)) - 1}"
    return f"H7 {req}"


def old_h7(plugin: dict) -> Optional[str]:
    """The registry's `h7` range, when it sets one."""
    h7 = plugin.get("h7")
    return h7 if isinstance(h7, str) and h7.strip() else None


def status(plugin: dict) -> str:
    """Where a plugin stands: "old" (built for an older H7), "default"
    (ships with H7) or "library" (one install away)."""
    if old_h7(plugin):
        return "old"
    return "default" if plugin.get("default") else "library"


#: Each status's words, on cards, filters and the detail page.
STATUS = {"default": "Ships with H7", "library": "In the library", "old": "For an older H7"}


def status_label(plugin: dict) -> str:
    h7 = old_h7(plugin)
    return f"For {built_for(h7)}" if h7 else STATUS[status(plugin)]


def badge(plugin: dict) -> str:
    """The tier badge, then a chip for a default plugin or one built for an
    older H7."""
    t = tier(plugin)
    out = f'<span class="pl-tier {esc(t)}" title="{esc(TIERS[t][1])}">{esc(TIERS[t][0])}</span>'
    if plugin.get("default"):
        out += ' <span class="pl-chip on"><i></i>Ships with H7</span>'
    h7 = old_h7(plugin)
    if h7:
        out += f' <span class="pl-chip old" title="Runs on H7 {esc(h7)} only"><i></i>for {esc(built_for(h7))}</span>'
    return out


def publisher(plugin: dict) -> str:
    version = latest(plugin)
    names = [a for a in version.get("authors") or [] if isinstance(a, str) and a.strip()]
    if names == ["h7"]:
        return "H7"
    return ", ".join(names) or "Unknown"


def monogram(name: str, big: bool = False) -> str:
    """The plugin's icon: its first letter on a tile. The registry carries
    no icons yet, so every plugin gets one drawn from its name."""
    # One look for every tile: a shade per name read as a meaning it did
    # not have.
    cls = "pl-icon big" if big else "pl-icon"
    return f'<span class="{cls}" aria-hidden="true">{esc(name[:1].upper())}</span>'


def install_command(name: str, plugin: dict) -> str:
    return f"h7 plugin reset-defaults {name}" if plugin.get("default") and not old_h7(plugin) else f"h7 plugin install {name}"


def copy_line(command: str) -> str:
    """A command on one line with a copy button (site/plugins.js shows the
    button where the clipboard works)."""
    return (
        f'<div class="pl-cmd"><code><span class="pr" aria-hidden="true">$ </span>{esc(command)}</code>'
        f'<button type="button" class="pl-copy" data-copy="{esc(command)}" hidden>Copy</button></div>'
    )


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
    lines = text.lstrip("\ufeff").split("\n")
    if lines and lines[0].strip().lower() in (f"# {name}", f"# h7-{name}"):
        text = "\n".join(lines[1:])
    body, _ = markdown.render(unimage(text), link_fixer(name, shots))
    body = scope_ids(body, "readme--")
    # The page has its own h1; the README's headings start at h2.
    return re.sub(r"<(/?)h1([ >])", r"<\1h2\2", body)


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
    return fold("\n".join(rows), "versions")


#: Services that reach past H7's own screen: shown in orange.
POWERFUL = {"approvals", "exec", "history", "agents", "model", "net", "fs", "secrets", "tools"}

BRAND_ROWS = ("XX.....XXXXXX", "XX.....XXXXXX", "XXXXX......XX", "XX..XX....XX.") + ("XX..XX...XX..",) * 4


def mark(width: int, height: int, fill: str = "currentColor", cls: str = "") -> str:
    rects = "".join(
        f'<rect x="{x}" y="{y}" width=".9" height=".9"/>'
        for y, row in enumerate(BRAND_ROWS)
        for x, c in enumerate(row)
        if c == "X"
    )
    klass = f' class="{cls}"' if cls else ""
    return (
        f'<svg{klass} viewBox="0 0 12.9 7.9" width="{width}" height="{height}" fill="{fill}" '
        f'shape-rendering="crispEdges" aria-hidden="true" focusable="false">{rects}</svg>'
    )


OUT = (
    '<svg class="out" viewBox="0 0 7 7" width="7" height="7" fill="currentColor" shape-rendering="crispEdges" '
    'aria-hidden="true" focusable="false"><path d="M2 0h5v5H6V2H5V1H2zM4 2h1v1H4zM3 3h1v1H3zM2 4h1v1H2zM1 5h1v1H1zM0 6h1v1H0z"/></svg>'
)

CURRENT = ' aria-current="page"'
HOT = ' class="hot"'
NAV = (("/docs/", "Docs"), ("/plugins/", "Plugins"), ("/roadmap/", "Roadmap"), ("/changelog/", "Changelog"))


def _nav_links() -> str:
    return "".join(
        f'<a href="{url}"{CURRENT if text == "Plugins" else ""}>{text}</a>' for url, text in NAV
    )


def masthead() -> str:
    """The site's header (site-next's design: /home.css and /pages.css)."""
    return f"""<div class="masthead">
  <header class="top wrap">
    <a class="brand" href="/" aria-label="H7, home">{mark(52, 32)}</a>
    <nav class="top-nav" aria-label="Site">{_nav_links()}</nav>
    <div class="top-end">
      <a class="top-gh" href="{GITHUB}">GitHub{OUT}</a>
      <a class="key key-s key-ember" href="/#install">Install</a>
      <details class="top-menu">
        <summary>Menu</summary>
        <nav aria-label="Site, on a small screen">{_nav_links()}<a href="{GITHUB}">GitHub{OUT}</a></nav>
      </details>
    </div>
  </header>
</div>"""


def footer() -> str:
    links = "".join(f'<a href="{u}">{t}</a>' for u, t in NAV) + f'<a href="/status/">Status</a><a href="{GITHUB}">GitHub</a><a href="/docs/guide/privacy/">Privacy</a>'
    return f"""<footer class="foot">
  <div class="wrap">
    <p class="foot-say"><span>A platform for all your agents.</span> <span>We cover the infrastructure for you.</span></p>
    <div class="foot-row">
      <a class="foot-mark" href="/" aria-label="H7, home">{mark(208, 128, "#ff6a1f", "footmark")}</a>
      <div class="foot-go">
        <a class="key key-ember key-go" href="/#install">Install H7</a>
        <p>Free. No account.</p>
      </div>
    </div>
    <div class="foot-base">
      <nav class="foot-nav" aria-label="Footer">{links}</nav>
      <p>H7 is early. Expect changes.</p>
    </div>
  </div>
  <div class="edge edge-o foot-edge" aria-hidden="true"></div>
</footer>"""


def service_names(version: dict) -> List[str]:
    services = version.get("services")
    if isinstance(services, dict):
        return sorted(services)
    permissions = version.get("permissions")
    if isinstance(permissions, dict):
        return sorted(k for k, v in permissions.items() if v is not False)
    return []


def powerful(version: dict, name: str) -> bool:
    services = version.get("services") if isinstance(version.get("services"), dict) else {}
    spec = services.get(name) if isinstance(services.get(name), dict) else {}
    return name in POWERFUL or "bypass" in (spec.get("scopes") or []) or name in ("run", "bypass")


def service_tags(version: dict, limit: int = 3) -> str:
    names = service_names(version)
    if not names:
        return '<span class="pl-svc none">no services</span>'
    shown = "".join(
        f'<span class="pl-svc{" hot" if powerful(version, n) else ""}">{esc(n)}</span>' for n in names[:limit]
    )
    if len(names) > limit:
        shown += f'<span class="pl-svc more">+{len(names) - limit}</span>'
    return shown


# ---------------------------------------------------------------- browse


def card(name: str, plugin: dict) -> str:
    """One plugin in the grid. The name is the card's link (stretched over
    it by style); the copy button sits above that link."""
    version = latest(plugin)
    words = " ".join([name, str(version.get("description", ""))] + [str(k) for k in version.get("keywords") or []])
    cats = categories(version)
    st = status(plugin)
    t = tier(plugin)
    # One line for every card: the status, and for a library plugin a copy
    # button for its install line (site/plugins.js shows it), so the cards
    # in a row keep one height.
    command = install_command(name, plugin)
    foot = (
        f'<button type="button" class="pl-copy pl-copy-s" data-copy="{esc(command)}" title="{esc(command)}" hidden>Copy install</button>'
        if st == "library"
        else ""
    )
    return (
        f'<li class="pl-card" data-search="{esc(words.lower())}" data-name="{esc(name)}" data-status="{st}"'
        f' data-cats="{esc(" ".join(slug(c) for c in cats))}">'
        f'<div class="pl-card-top">{monogram(name)}<div class="pl-card-id">'
        f'<h3><a href="/plugins/{esc(name)}">{esc(name)}</a></h3>'
        f'<p class="pl-by"><span class="pl-pub">{esc(publisher(plugin))}</span>'
        f'<span class="pl-tier {esc(t)}" title="{esc(TIERS[t][1])}">{esc(TIERS[t][0])}</span></p>'
        f"</div><span class=\"pl-ver\">v{esc(plugin['latest'])}</span></div>"
        f'<p class="pl-desc">{esc(version.get("description", ""))}</p>'
        f'<div class="pl-svcs" aria-label="Services it uses">{service_tags(version)}</div>'
        f'<div class="pl-card-foot"><span class="pl-chip {"on" if st == "default" else st}"><i></i>{esc(status_label(plugin))}</span>{foot}</div>'
        "</li>"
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
    """Recommended: plugins for this H7 before those for an older one; then
    official, verified, community; by name within."""
    rank = {"official": 0, "verified": 1, "community": 2}
    return sorted(plugins, key=lambda n: (status(plugins[n]) == "old", rank[tier(plugins[n])], n))


def filters(plugins: Dict[str, dict], cats: Dict[str, List[str]], current: Optional[str], shown: Optional[Dict[str, dict]] = None) -> str:
    """The side panel: what to show (site/plugins.js), counted in the
    plugins on the page (`shown`), and the categories (pages of their own,
    so they work without JavaScript)."""
    shown = plugins if shown is None else shown
    counts = {k: sum(1 for p in shown.values() if status(p) == k) for k in STATUS}
    shows = [("all", "All", len(shown))] + [(k, STATUS[k], counts[k]) for k in STATUS if counts[k]]
    buttons = "".join(
        f'<li><button type="button" data-show="{k}" aria-pressed="{"true" if k == "all" else "false"}">'
        f"{esc(text)}<span>{n}</span></button></li>"
        for k, text, n in shows
    )
    total = len({n for names in cats.values() for n in names})
    links = [
        f'<li><a href="/plugins/"{"" if current else CURRENT}>All categories<span>{total}</span></a></li>'
    ]
    for c, names in cats.items():
        attr = ' aria-current="page"' if c == current else ""
        links.append(f'<li><a href="/plugins/category/{esc(slug(c))}"{attr}>{esc(c)}<span>{len(names)}</span></a></li>')
    return (
        '<aside class="pl-filters" aria-label="Filters">'
        f'<div class="pl-fgroup" data-js hidden><h2>Show</h2><ul class="pl-show">{buttons}</ul></div>'
        f'<nav class="pl-fgroup" aria-label="Categories"><h2>Categories</h2><ul class="pl-cats">{"".join(links)}</ul></nav>'
        "</aside>"
    )


def browse(plugins: Dict[str, dict], shown: Dict[str, dict], cats: Dict[str, List[str]], current: Optional[str]) -> str:
    """The grid with its search, sort and filters: the index page, or one
    category's page."""
    n = len(shown)
    return f"""<div class="wrap pl-browse">
{filters(plugins, cats, current, shown)}
<div class="pl-results">
  <div class="pl-bar">
    <div class="pl-search" id="find" hidden>
      <label class="sr-only" for="q">Search plugins</label>
      <input type="search" id="q" autocomplete="off" spellcheck="false" placeholder="Search plugins" aria-controls="plugins"><kbd aria-hidden="true">/</kbd>
    </div>
    <div class="pl-sort" data-js hidden>
      <label for="sort">Sort</label>
      <select id="sort"><option value="rec">Recommended</option><option value="az">Name, A to Z</option><option value="za">Name, Z to A</option></select>
    </div>
  </div>
  <p class="pl-count" id="count" role="status">{n} plugin{"" if n == 1 else "s"}</p>
  <ul class="pl-grid" id="plugins">{"".join(card(x, shown[x]) for x in order(shown))}</ul>
  <p class="pl-none" id="none" hidden>No plugin matches. Try fewer words, or <a href="/plugins/">every plugin</a>.</p>
  <p class="pl-more">Want one that is not here? <a href="/docs/plugins/first-plugin">Write your first plugin</a>, or read <a href="/docs/guide/plugins">how plugins are installed and what they may use</a>.</p>
</div>
</div>"""


def hero(crumb: str, title: str, lede: str, facts: str = "") -> str:
    """The head of the index and category pages: the site's page head
    (pages.css `.page-head`, as on the roadmap and status pages), so its
    label, title, lede and rule sit on the same edges as theirs."""
    return f"""<div class="hb" aria-hidden="true" style="--art:url(/img/art/block.svg);--ah:10"></div>
<div class="page-head pl-hero"><div class="wrap">
  <p class="label pl-crumb">{crumb}</p>
  <h1>{title}</h1>
  <p class="lede">{lede}</p>{facts}
</div></div>"""


def index_page(plugins: Dict[str, dict]) -> str:
    cats = by_category(plugins)
    default = sum(1 for p in plugins.values() if status(p) == "default")
    facts = (
        f'<ul class="pl-stats"><li><strong>{len(plugins)}</strong> plugins</li><li><strong>{default}</strong> ship with H7</li>'
        f"<li><strong>{len(cats)}</strong> categories</li></ul>"
    )
    lede = (
        "Plugins are small Luau programs, each in its own sandbox. Each one lists the services it uses, "
        "and H7 shows you that list before you install it."
    )
    return hero('<a href="/plugins/">Plugins</a>', "The plugin library.", lede, facts) + browse(plugins, plugins, cats, None)


def category_page(cat: str, names: List[str], plugins: Dict[str, dict], cats: Dict[str, List[str]]) -> str:
    chosen = {n: plugins[n] for n in names}
    lede = f"{len(names)} plugin{'' if len(names) == 1 else 's'} in {esc(cat)}."
    crumb = f'<a href="/plugins/">Plugins</a><span aria-hidden="true">/</span><span>{esc(cat)}</span>'
    return hero(crumb, esc(cat), lede) + browse(plugins, chosen, cats, cat)


# ---------------------------------------------------------------- one plugin


def _dl(rows: List[Tuple[str, str]], cls: str) -> str:
    return f'<dl class="{cls}">' + "".join(f"<div><dt>{k}</dt><dd>{v}</dd></div>" for k, v in rows) + "</dl>"


def facts_html(name: str, plugin: dict, names: set) -> str:
    """The side panel's facts. A licence is not shown: the README says it."""
    version = latest(plugin)
    h7 = version.get("h7") if isinstance(version.get("h7"), dict) else {}
    deps = version.get("dependencies") if isinstance(version.get("dependencies"), dict) else {}
    t = tier(plugin)
    rows = [
        ("Version", f"<code>{esc(plugin['latest'])}</code>"),
        ("Publisher", f'{esc(publisher(plugin))} <span class="pl-tier {esc(t)}" title="{esc(TIERS[t][1])}">{esc(TIERS[t][0])}</span>'),
        ("Needs H7", f"<code>{esc(h7['min'])}</code> or newer" if h7.get("min") else "any"),
    ]
    old = old_h7(plugin)
    if old:
        rows.append(("Runs on", f"{esc(built_for(old))} only"))
    rows.append(
        (
            "Categories",
            ", ".join(f'<a href="/plugins/category/{esc(slug(c))}">{esc(c)}</a>' for c in categories(version)),
        )
    )
    if deps:
        rows.append(
            (
                "Requires",
                ", ".join(f'<a href="/plugins/{esc(d)}">{esc(d)}</a>' if d in names else esc(d) for d in sorted(deps)),
            )
        )
    keywords = [k for k in version.get("keywords") or [] if isinstance(k, str)]
    if keywords:
        rows.append(("Keywords", ", ".join(esc(k) for k in keywords)))
    rows.append(("Folder", f"<code>~/.h7/plugins/{esc(name)}/</code>"))
    repo = version.get("repository")
    if isinstance(repo, str) and repo.startswith("https://"):
        rows.append(("Source", f'<a href="{esc(repo)}">{esc(re.sub(r"^https://", "", repo))}</a>'))
    return '<div class="table">' + _dl(rows, "pl-facts") + "</div>"


def _strings(value) -> List[str]:
    return [v for v in value if isinstance(v, str)] if isinstance(value, list) else []


def _named(value) -> List[str]:
    """A card line of ``{label, detail}`` entries, as HTML."""
    out = []
    for e in value if isinstance(value, list) else []:
        if not isinstance(e, dict) or not isinstance(e.get("label"), str):
            continue
        detail = e.get("detail")
        line = f"<code>{esc(e['label'])}</code>"
        if isinstance(detail, str) and detail.strip():
            line += f" {esc(detail.strip())}"
        out.append(line)
    return out


def trust_html(plugin: dict) -> str:
    """The trust card of the plugin's latest version (plugin API v3 17.3),
    as build_index.py wrote it next to ``trust``: what it can do and what
    checked it. Every badge comes from a check. Empty without a card."""
    card = plugin.get("trust_card")
    if not isinstance(card, dict):
        return ""
    rows = []
    can_do = _strings(card.get("can_do"))
    if can_do:
        rows.append(("What it can do", " ".join(esc(d) for d in can_do)))
    for key, title in (("network", "Network"), ("programs", "Programs")):
        items = _strings(card.get(key))
        if items:
            rows.append((title, _words(items)))
    outside = _strings(card.get("outside_sandbox"))
    if outside:
        rows.append(("Outside the sandbox", "; ".join(f"<code>{esc(o)}</code>" for o in outside)))
    for key, title in (("hooks", "Hooks"), ("tools", "Model tools"), ("jobs", "Jobs")):
        lines = _named(card.get(key))
        if lines:
            rows.append((title, "; ".join(lines)))
    authors = ", ".join(esc(a) for a in _strings(card.get("authors")))
    if card.get("verified") is True:
        authors = f"{authors}, verified" if authors else "verified"
    if authors:
        rows.append(("Author", authors))
    checks = []
    if isinstance(card.get("scan"), str) and card["scan"]:
        checks.append(f"scan {esc(card['scan'])}")
    if isinstance(card.get("quality"), str) and card["quality"]:
        checks.append(esc(card["quality"]))
    works = _strings(card.get("works_with"))
    if works:
        checks.append("works with H7 " + ", ".join(esc(w) for w in works))
    commit = card.get("commit")
    if isinstance(commit, str) and commit:
        link = f'<a href="{GITHUB}/commit/{esc(commit)}"><code>{esc(commit[:12])}</code></a>'
        checks.append(f"built by H7 CI from {link}")
    if checks:
        rows.append(("Checks", "; ".join(checks)))
    labels = _strings(card.get("labels"))
    if labels:
        rows.append(("Labels", " ".join(f'<span class="pl-tier">{esc(label)}</span>' for label in labels)))
    if not rows:
        return ""
    return '<h2 class="pl-side-h" id="trust">Trust card</h2><div class="table">' + _dl(rows, "pl-facts pl-trust") + "</div>"


def install_html(name: str, plugin: dict) -> str:
    """The install panel of the plugin's header."""
    h7 = old_h7(plugin)
    if h7:
        return (
            f'<p class="pl-get-h">For {esc(built_for(h7))}.</p>'
            f"{copy_line(f'h7 plugin install {name}')}"
            f'<p class="pl-get-n"><b>For {esc(built_for(h7))}.</b> Built on that H7\'s services, it does not start on'
            f" other H7s, and they do not install it. Run this on {esc(built_for(h7))}.</p>"
        )
    if plugin.get("default"):
        return (
            '<p class="pl-get-h">Installed with H7.</p>'
            f"{copy_line(f'h7 plugin reset-defaults {name}')}"
            '<p class="pl-get-n">It ships with H7. Run this only to bring it back after removing or changing it.</p>'
        )
    return (
        '<p class="pl-get-h">Install</p>'
        f"{copy_line(f'h7 plugin install {name}')}"
        '<p class="pl-get-n">Or press <code>i</code> on it in <code>/plugins</code>, Browse.</p>'
    )


def adds_html(version: dict) -> str:
    """What the plugin adds to H7: commands, keys, settings and hooks, from
    its plugin.toml (as the index carries them)."""
    parts = []
    commands = version.get("commands") if isinstance(version.get("commands"), dict) else {}
    if commands:
        rows = [
            (f"<code>/{esc(c)}</code>", esc((v or {}).get("description", "") if isinstance(v, dict) else ""))
            for c, v in sorted(commands.items())
        ]
        parts.append('<h3 id="commands">Commands</h3>' + _dl(rows, "pl-list"))
    keys = version.get("keys") if isinstance(version.get("keys"), dict) else {}
    if keys:
        rows = []
        for k, v in sorted(keys.items()):
            v = v if isinstance(v, dict) else {}
            rows.append((f"<kbd>{esc(v.get('keys', k))}</kbd>", esc(v.get("description", k))))
        parts.append('<h3 id="keys">Keys</h3>' + _dl(rows, "pl-list"))
    settings = version.get("settings") if isinstance(version.get("settings"), dict) else {}
    if settings:
        rows = []
        for k, v in sorted(settings.items()):
            v = v if isinstance(v, dict) else {}
            title = esc(v.get("title") or k)
            what = f"<strong>{title}</strong>"
            help_text = v.get("help")
            if isinstance(help_text, str) and help_text.strip():
                what += f"<br>{esc(help_text.strip())}"
            default = v.get("default")
            if default not in (None, "", []):
                what += f'<br><span class="pl-default">Default: <code>{esc(str(default).lower() if isinstance(default, bool) else default)}</code></span>'
            rows.append((f"<code>{esc(k)}</code>", what))
        parts.append('<h3 id="settings">Settings</h3>' + _dl(rows, "pl-list"))
    hooks = version.get("hooks") if isinstance(version.get("hooks"), dict) else {}
    if hooks:
        rows = [
            (f"<code>{esc(h)}</code>", esc((v or {}).get("why", "") if isinstance(v, dict) else ""))
            for h, v in sorted(hooks.items())
        ]
        parts.append('<h3 id="hooks">Hooks</h3>' + _dl(rows, "pl-list"))
    return "\n".join(parts)


#: How many versions a plugin's Changelog and Versions sections show
#: before the rest fold away.
SHOWN = 3


def fold(body: str, what: str, level: str = "h3") -> str:
    """Keeps the first SHOWN versions of a Changelog or Versions section
    (each starts at a heading of `level`) in view and folds the rest into a
    `<details>`, which site/plugins.js opens when a link points inside it."""
    starts = [m.start() for m in re.finditer(rf"<{level}[ >]", body)]
    if len(starts) <= SHOWN + 1:
        return body
    cut = starts[SHOWN]
    rest = len(starts) - SHOWN
    return (
        body[:cut]
        + f'<details class="pl-fold"><summary><span class="pl-fold-n">{rest} older {what}</span>'
        + '<span class="pl-fold-t" aria-hidden="true"></span></summary>\n'
        + body[cut:]
        + "\n</details>"
    )


def changelog_html(name: str, text: str, shots: List[str]) -> str:
    body, _ = markdown.render(text, link_fixer(name, shots))
    body = scope_ids(body, "changelog--")
    # Its "# Changelog" title is the section's heading already.
    body = re.sub(r"<h1[^>]*>.*?</h1>", "", body, count=1, flags=re.S)
    # Its versions are its ## headings.
    body = fold(body, "versions", "h2")
    return re.sub(r"<(/?)h[2-4]([ >])", r"<\1h3\2", body)


def section_nav(name: str, present: List[Tuple[str, str]], here: str) -> str:
    """The plugin's sections, then its health page. On the health page the
    sections link back to the plugin's page."""
    base = "" if here == "about" else f"/plugins/{esc(name)}"
    links = [f'<a href="{base}#{sid}">{text}</a>' for sid, text in present]
    attr = ' aria-current="page"' if here == "health" else ""
    links.append(f'<a href="/plugins/{esc(name)}/health"{attr}>Health</a>')
    return (
        '<nav class="pl-tabs" aria-label="Sections of this plugin"><div class="wrap"><div class="pl-tabs-row">'
        + "".join(links)
        + "</div></div></nav>"
    )


SECTIONS = [("overview", "Overview"), ("permissions", "Permissions"), ("adds", "What it adds"), ("changelog", "Changelog"), ("versions", "Versions")]


def plugin_head(name: str, plugin: dict) -> str:
    version = latest(plugin)
    cats = categories(version)
    crumb = f'<a href="/plugins/">Plugins</a><span aria-hidden="true">/</span><a href="/plugins/category/{esc(slug(cats[0]))}">{esc(cats[0])}</a>'
    return f"""<div class="pl-head"><div class="wrap">
  <div class="pl-id">
    <p class="pl-crumb">{crumb}</p>
    <div class="pl-title">{monogram(name, True)}<div><h1>{esc(name)}</h1>
    <p class="pl-meta"><span class="pl-pub">{esc(publisher(plugin))}</span> {badge(plugin)} <span class="pl-ver">v{esc(plugin['latest'])}</span></p></div></div>
    <p class="pl-lede">{esc(version.get("description", ""))}</p>
  </div>
  <div class="pl-get" id="install">{install_html(name, plugin)}</div>
</div></div>"""


def pager(name: str, prev: Optional[str], nxt: Optional[str]) -> str:
    """Previous and next plugin: a row of its own below the page's columns,
    never inside them, so nothing can sit on top of it."""
    if not prev and not nxt:
        return ""
    out = ['<nav class="pl-pager wrap" aria-label="Other plugins">']
    if prev:
        out.append(f'<a class="prev" href="/plugins/{esc(prev)}" rel="prev"><span class="label">Previous</span>{esc(prev)}</a>')
    if nxt:
        out.append(f'<a class="next" href="/plugins/{esc(nxt)}" rel="next"><span class="label">Next</span>{esc(nxt)}</a>')
    out.append("</nav>")
    return "".join(out)


def plugin_page(
    name: str,
    plugin: dict,
    readme: Optional[str],
    names: set,
    changelog: Optional[str] = None,
    prev: Optional[str] = None,
    nxt: Optional[str] = None,
) -> str:
    version = latest(plugin)
    shots = screenshots(version)
    main = ['<section class="pl-sec" id="overview" aria-labelledby="overview-h"><h2 id="overview-h">Overview</h2>']
    if shots:
        main.append('<div class="pl-shots">')
        for shot in shots:
            src = f"/plugins/{esc(name)}/{esc(shot)}"
            main.append(f'<a href="{src}"><img src="{src}" alt="{esc(name)}: {esc(shot[7:])}" loading="lazy"></a>')
        main.append("</div>")
    if readme is not None:
        main.append('<div class="pl-prose" id="readme">' + readme_html(name, readme, shots) + "</div>")
    else:
        main.append(f'<div class="pl-prose"><p>{esc(version.get("description", ""))}.</p></div>')
    main.append("</section>")

    main.append('<section class="pl-sec" id="permissions" aria-labelledby="permissions-h"><h2 id="permissions-h">Permissions</h2>')
    lines = service_lines(version)
    if lines:
        main.append('<p class="pl-note">The services it uses, and what each lets it do. H7 shows you this list before you install it; an update asks again only when it adds to the list.</p><ul class="services pl-perms">')
        for svc, line in zip(service_names(version), lines):
            main.append(f'<li{HOT if powerful(version, svc) else ""}>{line}</li>')
        main.append("</ul>")
    else:
        main.append("<p class=\"pl-note\">Nothing beyond showing its own text: it asks for no services.</p>")
    main.append("</section>")

    adds = adds_html(version)
    present = present_sections(version, changelog is not None)
    if adds:
        main.append(f'<section class="pl-sec" id="adds" aria-labelledby="adds-h"><h2 id="adds-h">What it adds</h2>{adds}</section>')

    if changelog is not None:
        main.append('<section class="pl-sec" id="changelog" aria-labelledby="changelog-h"><h2 id="changelog-h">Changelog</h2>')
        main.append('<div class="pl-prose pl-log">' + changelog_html(name, changelog, shots) + "</div></section>")

    main.append('<section class="pl-sec" id="versions" aria-labelledby="versions-h"><h2 id="versions-h">Versions</h2>')
    main.append('<div class="pl-prose pl-versions">' + versions_html(name, plugin, shots) + "</div></section>")

    side = [
        '<aside class="pl-side" aria-label="About this plugin">',
        facts_html(name, plugin, names),
        trust_html(plugin),
        f'<p class="pl-links"><a href="/plugins/{esc(name)}/health">How it runs: health</a>'
        f'<a href="{GITHUB}/tree/staging/plugins/{esc(name)}">Source on GitHub{OUT}</a></p>',
        "</aside>",
    ]
    return "\n".join(
        [
            plugin_head(name, plugin),
            section_nav(name, present, "about"),
            '<div class="wrap pl-page">',
            '<div class="pl-main">' + "\n".join(main) + "</div>",
            "\n".join(side),
            "</div>",
            pager(name, prev, nxt),
        ]
    )


def present_sections(version: dict, has_changelog: bool) -> List[Tuple[str, str]]:
    """The sections a plugin's page has: "What it adds" only when it adds
    something, "Changelog" only with a CHANGELOG.md (the versions carry the
    registry's notes either way)."""
    skip = set()
    if not adds_html(version):
        skip.add("adds")
    if not has_changelog:
        skip.add("changelog")
    return [s for s in SECTIONS if s[0] not in skip]


def health_page(name: str, plugin: dict, has_changelog: bool = False) -> str:
    """The health tab: site/plugins.js fills #health from the collector."""
    present = present_sections(latest(plugin), has_changelog)
    return "\n".join(
        [
            plugin_head(name, plugin),
            section_nav(name, present, "health"),
            '<div class="wrap pl-page pl-one">',
            '<div class="pl-main"><section class="pl-sec"><h2>Health</h2>',
            '<p class="pl-note">How this plugin runs for the people who share plugin reports '
            "(the setting <code>telemetry/plugin_reports</code>, off by default): errors, stack frames, "
            "refusals, health checks and hook faults, per version and day, for the last 90 days. "
            "No install, person or message is in them.</p>",
            f'<div id="health" class="pl-prose" data-plugin="{esc(name)}"><p>Health needs JavaScript; '
            # A full URL: the link check does not follow it, and api/ is not a page.
            f'the same figures are at <a href="https://h7.adam.lol/api/plugin-reports/{esc(name)}">'
            f"h7.adam.lol/api/plugin-reports/{esc(name)}</a>.</p></div>",
            "</section></div>",
            "</div>",
        ]
    )


def document(title: str, body: str, description: str, kind: str = "plug-list") -> str:
    """A library page in the site's design: its header and footer come from
    /home.css and /pages.css (site-next's, served at the root), the library's
    own layout from /plugins.css."""
    return f"""<!DOCTYPE html>
<html lang="en-GB">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{esc(title)}</title>
<meta name="description" content="{esc(description)}">
<meta name="color-scheme" content="dark">
<meta name="theme-color" content="#0c0c0c">
<link rel="icon" href="/favicon.svg" type="image/svg+xml">
<link rel="stylesheet" href="/home.css">
<link rel="stylesheet" href="/pages.css">
<link rel="stylesheet" href="/plugins.css">
<script src="/plugins.js" defer></script>
</head>
<body class="sub-page plugins library {kind} has-hb">
<a class="skip" href="#content">Skip to the content</a>
{masthead()}
{body}
{footer()}
</body>
</html>
"""


#: The stylesheets and scripts a library page links, and where their bytes
#: are when the library is built (site-build.sh builds it before the
#: site-next overlay puts /home.css and /pages.css in site/).
ASSETS = ("/home.css", "/pages.css", "/plugins.css", "/plugins.js")


def stamp(text: str, root: Path) -> str:
    """Gives each of ASSETS that the page links a `?v=` and the first 10 hex
    digits of the file's SHA-256 (line endings as LF), as chrome.stamp does
    for the docs: vercel.json caches CSS and JS for a day but HTML not at
    all, so without it a new page could get an old stylesheet. A file found
    in neither site/ nor site-next/ is left alone."""
    import hashlib

    for url in ASSETS:
        for folder in ("site", "site-next"):
            path = root / folder / url.lstrip("/")
            if path.is_file():
                digest = hashlib.sha256(path.read_bytes().replace(b"\r\n", b"\n")).hexdigest()[:10]
                text = text.replace(f'"{url}"', f'"{url}?v={digest}"')
                break
    return text


def _write(path: Path, text: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with open(path, "w", encoding="utf-8", newline="\n") as f:
        f.write(text)


def _read(path: Path) -> Optional[str]:
    return path.read_text(encoding="utf-8") if path.is_file() else None


def write_site(out: Path, index: dict, root: Path) -> List[Path]:
    """Writes the library under `out` (emptied first) from `index` and the
    folders in `root/plugins/`, and returns the files written."""
    plugins = listed(index)
    names = set(plugins)
    if out.exists():
        shutil.rmtree(out)
    written = []

    def put(path: Path, text: str) -> None:
        _write(path, stamp(text, root))

    home = out / "index.html"
    put(home, document("H7 plugins", '<main id="content">' + index_page(plugins) + "</main>", "Every plugin in H7's registry."))
    written.append(home)
    cats = by_category(plugins)
    for cat, members in cats.items():
        path = out / "category" / f"{slug(cat)}.html"
        put(
            path,
            document(
                f"{cat} · H7 plugins",
                '<main id="content">' + category_page(cat, members, plugins, cats) + "</main>",
                f"H7 plugins in {cat}.",
            ),
        )
        written.append(path)
    # Previous and next follow the library's own order.
    ordered = order(plugins)
    for i, name in enumerate(ordered):
        plugin = plugins[name]
        folder = root / "plugins" / name
        readme = _read(folder / "README.md")
        files = latest(plugin).get("files") or []
        changelog = _read(folder / "CHANGELOG.md") if "CHANGELOG.md" in files else None
        for shot in screenshots(latest(plugin)):
            source = folder / shot
            if not source.is_file():
                raise LibraryError(f"plugins/{name}/{shot}: listed in index.json but missing")
            target = out / name / shot
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(source, target)
            written.append(target)
        prev = ordered[i - 1] if i > 0 else None
        nxt = ordered[i + 1] if i + 1 < len(ordered) else None
        page = out / f"{name}.html"
        put(
            page,
            document(
                f"{name} · H7 plugins",
                '<main id="content">' + plugin_page(name, plugin, readme, names, changelog, prev, nxt) + "</main>",
                str(latest(plugin).get("description", "")),
                "plug-one",
            ),
        )
        written.append(page)
        health = out / name / "health.html"
        put(
            health,
            document(f"{name} health · H7 plugins", '<main id="content">' + health_page(name, plugin, changelog is not None) + "</main>", f"How {name} runs: the author dashboard.", "plug-one"),
        )
        written.append(health)
    return written
